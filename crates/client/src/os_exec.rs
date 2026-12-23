// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe Windows OS executors for provisioning, UWF freeze, WFP/USB/hosts restrictions,
//! Phase 4 file operations, and safe Winlogon\Shell update apply/rollback.
//! Uses fixed argument arrays (`std::process::Command`, never `cmd /c` string concat) to
//! prevent command injection (OWASP A03). None of these mutating functions are called in tests.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use elab_proto::messages::{CanaryStatus, FreezeSummary};
use elab_proto::validate::{build_hosts_content, ensure_not_system_folder};

use crate::freeze::{DiskBusType, FreezePlanStep, VolumeInfo, build_freeze_setup_plan};
use crate::restrict::{hosts_matches_expected, newly_blocked_names};
use crate::state::{ClientConfig, ClientStore};
use crate::win::{SID_ADMINISTRATORS, SID_SYSTEM, SID_USERS};

const HOSTS_PATH: &str = r"C:\Windows\System32\drivers\etc\hosts";
const CANARY_PATH: &str = r"C:\ProgramData\ELab-canary.txt";
const SERVICE_NAME: &str = "ELabIstemci";
const STREAM_FIREWALL_RULE: &str = "ELab Ekran Yayini (7445 UDP)";

/// Decodes child-process output that may be UTF-8 or Windows UTF-16LE (e.g. `uwfmgr.exe` on Win11 26H2).
fn decode_cmd_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len().is_multiple_of(2) {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let nul_odd = bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        let pairs = bytes.len() / 2;
        if nul_odd * 2 > pairs {
            let u16s: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            return String::from_utf16_lossy(&u16s);
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn run_bin(bin: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("{bin} başlatılamadı: {e}"))?;
    let stdout = decode_cmd_output(&out.stdout);
    let stderr = decode_cmd_output(&out.stderr);
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(format!("{bin} hata ({}): {}", out.status, stderr.trim()))
    }
}

/// Applies read/write + no-execute ACLs to `O:` (student folder) using SIDs (locale-independent).
/// The client data directory uses [`apply_admin_only_acl`] instead: it holds
/// `client.key` and the offline uninstall secret, which standard users must never read.
pub fn apply_student_folder_acl(dir: &Path) -> Result<(), String> {
    let p = dir.to_string_lossy().to_string();
    // Grant Modify `(M)` (includes Delete/Rename required by Office atomic saves) and deny
    // Execute `(X)` on files only `(OI)(IO)` so directory traversal remains permitted.
    let user_perm = format!("*{SID_USERS}:(OI)(CI)(M)");
    let sys_perm = format!("*{SID_SYSTEM}:(OI)(CI)F");
    let adm_perm = format!("*{SID_ADMINISTRATORS}:(OI)(CI)F");
    let deny_exec = format!("*{SID_USERS}:(OI)(IO)(X)");
    run_bin(
        "icacls.exe",
        &[&p, "/inheritance:r", "/grant:r", &sys_perm, &adm_perm, &user_perm, "/deny", &deny_exec],
    )?;
    Ok(())
}

/// Removes ALL inherited access from a client data directory and grants only SYSTEM +
/// Administrators (`(OI)(CI)F`), so `client.key`, `client.crt` and `client-config.json`
/// (offline uninstall secret) are unreadable by standard users. Enrollment-time callers
/// propagate the error: a silently skipped ACL would leave the private key exposed (OWASP A01/A02).
pub fn apply_admin_only_acl(dir: &Path) -> Result<(), String> {
    let p = dir.to_string_lossy().to_string();
    let sys_perm = format!("*{SID_SYSTEM}:(OI)(CI)F");
    let adm_perm = format!("*{SID_ADMINISTRATORS}:(OI)(CI)F");
    run_bin("icacls.exe", &[&p, "/inheritance:r", "/grant:r", &sys_perm, &adm_perm])?;
    Ok(())
}

/// Hardens passwordless student accounts against network logon (`LimitBlankPasswordUse=1`)
/// and registers the `ELabIstemci` Windows service running as `LocalSystem`.
pub fn provision_service_and_acl(exe_path: &Path, store_dir: &Path) -> Result<(), String> {
    let _ = fs::create_dir_all(store_dir);
    apply_admin_only_acl(store_dir)?;

    // Ensure passwordless accounts cannot log in over SMB/RDP/WinRM (plan.md §5)
    run_bin(
        "reg.exe",
        &[
            "add",
            r"HKLM\SYSTEM\CurrentControlSet\Control\Lsa",
            "/v",
            "LimitBlankPasswordUse",
            "/t",
            "REG_DWORD",
            "/d",
            "1",
            "/f",
        ],
    )?;

    let bin_path = format!("\"{}\" service", exe_path.display());
    if crate::win::query_service_state_code(SERVICE_NAME).is_some() {
        let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            match crate::win::query_service_state_code(SERVICE_NAME) {
                None | Some(1) => break, // 1 = SERVICE_STOPPED
                _ => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        }
        let _ = run_bin("sc.exe", &["delete", SERVICE_NAME]);
        // Give SCM a moment to finish removing the deleted service entry before `sc create`.
        let del_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < del_deadline
            && crate::win::query_service_state_code(SERVICE_NAME).is_some()
        {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    run_bin(
        "sc.exe",
        &[
            "create",
            SERVICE_NAME,
            "binPath=",
            &bin_path,
            "start=",
            "auto",
            "depend=",
            "Winmgmt",
            "DisplayName=",
            "ELab Öğrenci İstemcisi",
        ],
    )?;
    let _ = run_bin(
        "sc.exe",
        &["failure", SERVICE_NAME, "reset=", "86400", "actions=", "restart/3000/restart/5000/restart/10000"],
    );
    ensure_stream_udp_firewall_rule()?;
    run_bin("sc.exe", &["start", SERVICE_NAME])?;
    Ok(())
}

/// Ensures Windows Firewall allows inbound `7445/udp` ONLY from `LocalSubnet` for Phase 1b
/// teacher screen broadcast (roadmap.md §1b). Uses fixed argument arrays (OWASP A03).
pub fn ensure_stream_udp_firewall_rule() -> Result<(), String> {
    let name_arg = format!("name={STREAM_FIREWALL_RULE}");
    let _ = run_bin("netsh.exe", &["advfirewall", "firewall", "delete", "rule", &name_arg]);
    run_bin(
        "netsh.exe",
        &[
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &name_arg,
            "dir=in",
            "action=allow",
            "protocol=UDP",
            "localport=7445",
            "remoteip=LocalSubnet",
            "profile=any",
        ],
    )?;
    Ok(())
}

/// Removes WFP rules, restores hosts, unblocks USB, removes the 7445/udp firewall rule,
/// deletes the Windows service, and purges local client credentials.
/// Restore steps are best-effort so the service is still removed, but every failure is reported
/// at the end (no fake success) and the original hosts backup is kept unless it was restored.
pub fn uninstall_cleanup(store: &ClientStore, restore_system: bool) -> Result<(), String> {
    let mut failed: Vec<String> = Vec::new();
    if let Err(e) = remove_wan_block_rules() {
        failed.push(format!("internet engeli: {e}"));
    }
    let orig_hosts = store.dir.join("hosts.orijinal");
    if orig_hosts.exists() {
        match restore_original_hosts(store) {
            Ok(()) => {
                let _ = std::fs::remove_file(&orig_hosts);
            }
            Err(e) => failed.push(format!("hosts geri yüklenemedi (yedek {} korunuyor): {e}", orig_hosts.display())),
        }
    }
    if let Err(e) = set_usb_storage_blocked(false) {
        failed.push(format!("USB: {e}"));
    }
    if let Err(e) = restore_winlogon_shell() {
        failed.push(format!("kabuk: {e}"));
    }
    let name_arg = format!("name={STREAM_FIREWALL_RULE}");
    let _ = run_bin("netsh.exe", &["advfirewall", "firewall", "delete", "rule", &name_arg]);
    if restore_system && is_uwf_currently_enabled() {
        run_bin("uwfmgr.exe", &["filter", "disable"])?;
    }
    // Delete the service registration and purge credentials BEFORE stopping the service,
    // so remote uninstall triggered from inside the service process cannot terminate itself
    // mid-cleanup.
    run_bin("sc.exe", &["delete", SERVICE_NAME])?;
    for name in ["client.key", "client.crt", "ca.crt", "client-config.json"] {
        let _ = std::fs::remove_file(store.dir.join(name));
    }
    let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("servis kaldırıldı fakat şu adımlar başarısız: {}", failed.join("; ")))
    }
}

/// Runs a PowerShell script with a fixed argument array (no `cmd /c` concatenation).
/// Scripts only ever interpolate values we produced ourselves (numbers, parsed IPs, letters).
fn run_ps(script: &str) -> Result<String, String> {
    run_bin(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script],
    )
}

/// Like `run_bin` but treats the listed exit codes as success (e.g. DISM 3010 = reboot required).
fn run_bin_codes(bin: &str, args: &[&str], ok_codes: &[i32]) -> Result<i32, String> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| format!("{bin} başlatılamadı: {e}"))?;
    let code = out.status.code().unwrap_or(-1);
    if ok_codes.contains(&code) {
        Ok(code)
    } else {
        Err(format!("{bin} hata ({code}): {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct RawVolume {
    letter: String,
    fs: String,
    bus: String,
    total_gb: u32,
    free_gb: u32,
    bitlocker_locked: bool,
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct RawFreezeInventory {
    edition_id: String,
    ram_gb: u32,
    uwf_present: bool,
    uwf_enabled: bool,
    volumes: Vec<RawVolume>,
}

/// Real machine facts for the freeze planner (edition, RAM, UWF feature, fixed volumes).
pub struct FreezeInventory {
    pub edition_id: String,
    pub ram_gb: u32,
    pub uwf_present: bool,
    pub uwf_enabled: bool,
    pub volumes: Vec<VolumeInfo>,
}

fn map_bus(bus: &str) -> DiskBusType {
    match bus.to_ascii_uppercase().as_str() {
        "NVME" => DiskBusType::Nvme,
        "SATA" | "ATA" => DiskBusType::Sata,
        "SAS" => DiskBusType::Sas,
        "RAID" => DiskBusType::Raid,
        "USB" => DiskBusType::Usb,
        "SD" | "MMC" => DiskBusType::Sd,
        _ => DiskBusType::Other,
    }
}

pub fn detect_freeze_inventory() -> Result<FreezeInventory, String> {
    const SCRIPT: &str = r#"$ErrorActionPreference='Stop'
$cv=Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$ram=[int][math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB)
$f=Get-WindowsOptionalFeature -Online -FeatureName Client-UnifiedWriteFilter -ErrorAction SilentlyContinue
$vols=@(Get-Volume | Where-Object { $_.DriveLetter -and $_.DriveType -eq 'Fixed' } | ForEach-Object {
  $l="$($_.DriveLetter):"; $bus='Other'
  try { $bus=[string](Get-Partition -DriveLetter $_.DriveLetter | Get-Disk).BusType } catch {}
  $bl=$false; try { $bl=((Get-BitLockerVolume -MountPoint $l -ErrorAction Stop).LockStatus -eq 'Locked') } catch {}
  [pscustomobject]@{letter=$l; fs=[string]$_.FileSystem; bus=$bus; total_gb=[int]($_.Size/1GB); free_gb=[int]($_.SizeRemaining/1GB); bitlocker_locked=$bl}
})
[pscustomobject]@{edition_id=[string]$cv.EditionID; ram_gb=$ram; uwf_present=[bool]$f; uwf_enabled=[bool]($f -and $f.State -eq 'Enabled'); volumes=$vols} | ConvertTo-Json -Depth 4 -Compress"#;
    let out = run_ps(SCRIPT)?;
    let raw: RawFreezeInventory =
        serde_json::from_str(out.trim()).map_err(|e| format!("envanter okunamadı: {e}"))?;
    if raw.edition_id.is_empty() || raw.ram_gb == 0 {
        return Err("Windows baskısı / RAM bilgisi okunamadı".into());
    }
    Ok(FreezeInventory {
        edition_id: raw.edition_id,
        ram_gb: raw.ram_gb,
        uwf_present: raw.uwf_present,
        uwf_enabled: raw.uwf_enabled,
        volumes: raw
            .volumes
            .into_iter()
            .map(|v| VolumeInfo {
                letter: v.letter,
                fs: v.fs,
                bus: map_bus(&v.bus),
                total_gb: v.total_gb,
                free_gb: v.free_gb,
                bitlocker_locked: v.bitlocker_locked,
            })
            .collect(),
    })
}

/// Connection-time inventory reported in `Hello` (replaces the former hardcoded values).
#[derive(serde::Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct HelloInventory {
    pub edition: String,
    pub display: String,
    pub build: u32,
    pub user: String,
    pub mac: String,
    pub prefix: u32,
    pub o_total: i64,
    pub o_free: i64,
}

impl HelloInventory {
    pub fn is_win10(&self) -> bool {
        self.build != 0 && self.build < 22000
    }
    pub fn os_version(&self) -> String {
        let major = if self.is_win10() { "10" } else { "11" };
        format!("Windows {major} {}", self.display).trim().to_owned()
    }
    pub fn netmask(&self) -> String {
        let p = self.prefix.min(32);
        let mask: u32 = if p == 0 { 0 } else { !0u32 << (32 - p) };
        std::net::Ipv4Addr::from(mask).to_string()
    }
}

pub fn detect_hello_inventory(local_ip: Option<std::net::IpAddr>) -> HelloInventory {
    // `ip` is a parsed IpAddr rendered by Rust — never attacker-controlled text.
    let ip = local_ip.map(|i| i.to_string()).unwrap_or_default();
    let script = format!(
        r#"$cv=Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$u=(Get-CimInstance Win32_ComputerSystem).UserName
$mac='';$pfx=24
try{{$a=Get-NetIPAddress -IPAddress '{ip}' -ErrorAction Stop|Select-Object -First 1;$pfx=$a.PrefixLength;$mac=(Get-NetAdapter -InterfaceIndex $a.InterfaceIndex).MacAddress}}catch{{}}
$o=Get-Volume -DriveLetter O -ErrorAction SilentlyContinue
[pscustomobject]@{{edition=[string]$cv.EditionID;display=[string]$cv.DisplayVersion;build=[int]$cv.CurrentBuild;user=[string]$u;mac=[string]$mac;prefix=[int]$pfx;o_total=[int64]$o.Size;o_free=[int64]$o.SizeRemaining}}|ConvertTo-Json -Compress"#
    );
    run_ps(&script)
        .ok()
        .and_then(|out| serde_json::from_str(out.trim()).ok())
        .unwrap_or_default()
}

fn labveri_exists() -> bool {
    run_ps("if(Get-Volume -FileSystemLabel 'LabVeri' -ErrorAction SilentlyContinue){'yes'}")
        .map(|o| o.trim() == "yes")
        .unwrap_or(false)
}

fn diskpart_script(store_dir: &Path, name: &str, body: &str) -> Result<(), String> {
    let script_path = store_dir.join(name);
    fs::write(&script_path, body).map_err(|e| format!("diskpart betiği yazılamadı: {e}"))?;
    let p = script_path.to_string_lossy().to_string();
    let res = run_bin("diskpart.exe", &["/s", &p]);
    let _ = fs::remove_file(&script_path);
    res.map(|_| ())
}

fn student_vhdx_path(store_dir: &Path) -> std::path::PathBuf {
    store_dir.join("ogrenci.vhdx")
}

/// Creates a Public Desktop shortcut to `O:\` (`Öğrenci Klasörü (O).lnk`) when `O:\` is mounted.
/// Idempotent; uses fixed literal strings only (no user input).
pub fn ensure_student_folder_shortcut() -> Result<(), String> {
    if !Path::new(r"O:\").exists() {
        return Ok(());
    }
    let lnk = Path::new(r"C:\Users\Public\Desktop\Öğrenci Klasörü (O).lnk");
    if lnk.exists() {
        return Ok(());
    }
    const SCRIPT: &str = r#"$ErrorActionPreference='Stop'
$ws = New-Object -ComObject WScript.Shell
$sc = $ws.CreateShortcut('C:\Users\Public\Desktop\Öğrenci Klasörü (O).lnk')
$sc.TargetPath = 'O:\'
$sc.WorkingDirectory = 'O:\'
$sc.IconLocation = 'shell32.dll,3'
$sc.Description = 'Öğrenci Klasörü (O:)'
$sc.Save()"#;
    run_ps(SCRIPT).map(|_| ())
}

/// Re-attaches the `O:` VHDX after every boot (diskpart attachments do not survive a restart).
pub fn ensure_student_vhdx_attached(store_dir: &Path) -> Result<(), String> {
    let vhdx = student_vhdx_path(store_dir);
    if !vhdx.exists() {
        return Ok(());
    }
    if !Path::new(r"O:\").exists() {
        let body = format!("select vdisk file=\"{}\"\r\nattach vdisk\r\n", vhdx.display());
        diskpart_script(store_dir, "attach-o.txt", &body)?;
    }
    let _ = ensure_student_folder_shortcut();
    Ok(())
}

/// Automated default `freeze setup` used by `ELab-Setup.exe` during student installation:
/// protects `C:`, leaves extra fixed volumes unprotected by default, creates `LabVeri` + `O:` VHDX,
/// and enables `Client-UnifiedWriteFilter`. Skips safely if UWF and `O:\` are already active.
pub fn execute_freeze_setup_default(
    folder_size_mb: u32,
    store_dir: &Path,
) -> Result<String, String> {
    if is_uwf_currently_enabled() && Path::new(r"O:\").exists() {
        return Ok("UWF ve O: zaten kurulu".into());
    }
    let inv = detect_freeze_inventory()?;
    let mut decisions = BTreeMap::new();
    decisions.insert("C:".to_owned(), true);
    for vol in crate::freeze::promptable_extra_volumes(&inv.volumes) {
        decisions.entry(vol).or_insert(false);
    }
    execute_freeze_setup(&decisions, folder_size_mb, store_dir)
}

/// Executes the corrected `freeze setup` plan on REAL inventory. Every mandatory step
/// propagates its error (nothing is silently ignored); re-running after a fix/reboot is
/// idempotent (existing LabVeri / VHDX are detected and skipped).
pub fn execute_freeze_setup(
    decisions: &BTreeMap<String, bool>,
    folder_size_mb: u32,
    store_dir: &Path,
) -> Result<String, String> {
    let inv = detect_freeze_inventory()?;
    let steps = build_freeze_setup_plan(
        &inv.edition_id,
        inv.uwf_present,
        inv.ram_gb,
        &inv.volumes,
        decisions,
        folder_size_mb,
    )
    .map_err(|e| e.to_string())?;

    for step in steps {
        match step {
            FreezePlanStep::DecryptBitLockerIfPresent => {
                // plan.md §13 (2026-12-15): BitLocker is decrypted without asking; but a running
                // decryption blocks Resize-Partition, so we stop and ask for a re-run.
                let status = run_ps(
                    "[string](Get-BitLockerVolume -MountPoint 'C:' -ErrorAction Stop).VolumeStatus",
                )
                .map_err(|e| format!("BitLocker durumu okunamadı: {e}"))?;
                match status.trim() {
                    "FullyDecrypted" | "" => {}
                    "DecryptionInProgress" => {
                        return Err("BitLocker şifre çözme sürüyor; bitince 'freeze setup' tekrar çalıştırılmalı".into());
                    }
                    _ => {
                        run_ps("Disable-BitLocker -MountPoint 'C:' | Out-Null")?;
                        return Err("BitLocker şifre çözme başlatıldı; bitince 'freeze setup' tekrar çalıştırılmalı".into());
                    }
                }
            }
            FreezePlanStep::DisableHibernationAndFastStartup => {
                run_bin("powercfg.exe", &["/h", "off"])?;
                run_bin(
                    "reg.exe",
                    &[
                        "add",
                        r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Power",
                        "/v",
                        "HiberbootEnabled",
                        "/t",
                        "REG_DWORD",
                        "/d",
                        "0",
                        "/f",
                    ],
                )?;
            }
            FreezePlanStep::DisableVssAndDiskWritingTasks => {
                // "No items found" is a non-zero exit when there are no shadows: not an error.
                let _ = run_bin("vssadmin.exe", &["delete", "shadows", "/all", "/quiet"]);
                let _ = run_bin("schtasks.exe", &["/Change", "/TN", r"\Microsoft\Windows\Defrag\ScheduledDefrag", "/Disable"]);
            }
            FreezePlanStep::DisablePagefileOnC => {
                run_ps("$ErrorActionPreference='Stop'; $cs=Get-CimInstance Win32_ComputerSystem; if($cs.AutomaticManagedPagefile){Set-CimInstance -InputObject $cs -Property @{AutomaticManagedPagefile=$false}}; $pf=Get-CimInstance Win32_PageFileSetting; if($pf){$pf | Remove-CimInstance}")?;
            }
            FreezePlanStep::ShrinkVolumeForLabVeri { source_volume } => {
                if labveri_exists() {
                    continue;
                }
                let letter: String = source_volume.chars().filter(char::is_ascii_alphabetic).take(1).collect();
                if letter.is_empty() {
                    return Err(format!("geçersiz birim: {source_volume}"));
                }
                // UWF disables `defragsvc`, which Windows requires to query/shrink an NTFS partition.
                // Temporarily switch `defragsvc` to Manual during the shrink and restore it afterwards.
                let script = format!(
                    "$ErrorActionPreference='Stop'; $svc=Get-Service defragsvc -ErrorAction SilentlyContinue; $wasDisabled=($svc -and $svc.StartType -eq 'Disabled'); if($wasDisabled){{ Set-Service defragsvc -StartupType Manual }}; try {{ $p=Get-Partition -DriveLetter '{letter}'; $s=Get-PartitionSupportedSize -DriveLetter '{letter}'; $target=[math]::Max($s.SizeMin, $p.Size - 10GB); if(($p.Size - $target) -lt 4GB){{ throw 'Yeterli küçültme alanı yok (taşınamayan dosyalar). Yeniden başlatıp tekrar deneyin.' }}; Resize-Partition -DriveLetter '{letter}' -Size $target; $d=New-Partition -DiskNumber $p.DiskNumber -UseMaximumSize -AssignDriveLetter:$false; Format-Volume -Partition $d -FileSystem NTFS -NewFileSystemLabel 'LabVeri' -Confirm:$false | Out-Null }} finally {{ if($wasDisabled){{ Stop-Service defragsvc -Force -ErrorAction SilentlyContinue; Set-Service defragsvc -StartupType Disabled -ErrorAction SilentlyContinue }} }}"
                );
                run_ps(&script)?;
            }
            FreezePlanStep::MovePagefileToHiddenLabVeri { size_gb } => {
                // A pagefile needs a drive letter: give LabVeri a free letter (Z..P) and hide it
                // from Explorer via NoDrives, then point PagingFiles at it (replaces '?:\').
                let mb = size_gb * 1024;
                let script = format!(
                    r#"$ErrorActionPreference='Stop'
$v=Get-Volume -FileSystemLabel 'LabVeri'
$part=Get-Partition -Volume $v
if(-not $part.DriveLetter -or $part.DriveLetter -eq [char]0){{
  $used=(Get-Volume | Where-Object DriveLetter | ForEach-Object {{ [string]$_.DriveLetter }})
  $free=[char[]](90..80) | Where-Object {{ $used -notcontains [string]$_ }} | Select-Object -First 1
  if(-not $free){{ throw 'LabVeri için boş sürücü harfi yok' }}
  Set-Partition -InputObject $part -NewDriveLetter $free
  $part=Get-Partition -Volume (Get-Volume -FileSystemLabel 'LabVeri')
}}
$L=[string]$part.DriveLetter
$cs=Get-CimInstance Win32_ComputerSystem; if($cs.AutomaticManagedPagefile){{Set-CimInstance -InputObject $cs -Property @{{AutomaticManagedPagefile=$false}}}}
New-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management' -Name PagingFiles -PropertyType MultiString -Value @("$($L):\pagefile.sys {mb} {mb}") -Force | Out-Null
$k='HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer'
if(-not (Test-Path $k)){{ New-Item -Path $k -Force | Out-Null }}
$bit=[int][math]::Pow(2, [int][char]$L - 65)
$cur=[int](Get-ItemProperty -Path $k -Name NoDrives -ErrorAction SilentlyContinue).NoDrives
New-ItemProperty -Path $k -Name NoDrives -PropertyType DWord -Value ($cur -bor $bit) -Force | Out-Null"#
                );
                run_ps(&script)?;
            }
            FreezePlanStep::CreateFixedVhdxForO { size_mb } => {
                // diskpart works on every edition; New-VHD needs the Hyper-V module (not on Education).
                let vhdx = student_vhdx_path(store_dir);
                if !vhdx.exists() {
                    if Path::new(r"O:\").exists() {
                        return Err("O: sürücü harfi başka bir birim tarafından kullanılıyor".into());
                    }
                    let body = format!(
                        "create vdisk file=\"{0}\" maximum={size_mb} type=fixed\r\nselect vdisk file=\"{0}\"\r\nattach vdisk\r\nconvert gpt\r\ncreate partition primary\r\nformat fs=ntfs label=\"OgrenciKlasoru\" quick\r\nassign letter=O\r\n",
                        vhdx.display()
                    );
                    diskpart_script(store_dir, "create-o.txt", &body)?;
                } else {
                    ensure_student_vhdx_attached(store_dir)?;
                }
                let _ = ensure_student_folder_shortcut();
            }
            FreezePlanStep::ApplyNoExecuteAclToOAndProgramData => {
                apply_student_folder_acl(Path::new(r"O:\"))?;
                // The client dir is SYSTEM/Administrators only (mTLS key + uninstall secret).
                apply_admin_only_acl(store_dir)?;
            }
            FreezePlanStep::EnableUwfFeature => {
                UWF_ABSENT_CACHED.store(false, std::sync::atomic::Ordering::Relaxed);
                UWF_FAILED_ROUNDS.store(0, std::sync::atomic::Ordering::Relaxed);
                if !inv.uwf_enabled {
                    run_bin_codes(
                        "dism.exe",
                        &["/Online", "/Enable-Feature", "/FeatureName:Client-UnifiedWriteFilter", "/All", "/NoRestart"],
                        &[0, 3010],
                    )?;
                    // uwfmgr is usable only after the feature is active: finish after a restart.
                    return Ok("UWF özelliği etkinleştirildi; yeniden başlatıp 'freeze setup' tekrar çalıştırılmalı".into());
                }
                // plan.md §13: 8 GB **Disk** overlay (a RAM overlay loses everything on power
                // loss and cannot be sized on an 8 GB machine), thresholds %70 / %90 of 8192.
                run_bin("uwfmgr.exe", &["overlay", "set-type", "Disk"])?;
                run_bin("uwfmgr.exe", &["overlay", "set-size", "8192"])?;
                run_bin("uwfmgr.exe", &["overlay", "set-warningthreshold", "5734"])?;
                run_bin("uwfmgr.exe", &["overlay", "set-criticalthreshold", "7372"])?;
                let uwf_idempotent = |args: &[&str]| -> Result<(), String> {
                    match run_bin("uwfmgr.exe", args) {
                        Ok(_) => Ok(()),
                        Err(e) => {
                            let low = e.to_ascii_lowercase();
                            if low.contains("already")
                                || low.contains("zaten")
                                || low.contains("0x800700b7")
                            {
                                Ok(())
                            } else {
                                Err(e)
                            }
                        }
                    }
                };
                uwf_idempotent(&["volume", "protect", "C:"])?;
                for (vol, &protect) in decisions {
                    if !protect {
                        continue;
                    }
                    let Ok(drive) = normalize_drive_letter(vol) else {
                        continue;
                    };
                    if drive.eq_ignore_ascii_case("C:") {
                        continue;
                    }
                    uwf_idempotent(&["volume", "protect", &drive])?;
                }
                let dir = store_dir.to_string_lossy().to_string();
                uwf_idempotent(&["file", "add-exclusion", &dir])?;
            }
            FreezePlanStep::RebootFilterOff => {
                run_bin("uwfmgr.exe", &["filter", "disable"])?;
            }
        }
    }
    Ok("dondurma kurulumu tamamlandı (filtre kapalı; açmak için freeze on + yeniden başlatma)".into())
}

fn run_uwf_idempotent(args: &[&str]) -> Result<(), String> {
    match run_bin("uwfmgr.exe", args) {
        Ok(_) => Ok(()),
        Err(e) => {
            let low = e.to_ascii_lowercase();
            if low.contains("already") || low.contains("zaten") || low.contains("0x800700b7") {
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

/// `enabled`/`reboot` from the teacher. The intended next-boot state is persisted by the
/// caller (`ClientConfig::freeze_intent_next`) so the UI can flag unauthorized changes.
pub fn set_uwf_enabled(enabled: bool, reboot: bool) -> Result<(), String> {
    UWF_ABSENT_CACHED.store(false, std::sync::atomic::Ordering::Relaxed);
    UWF_FAILED_ROUNDS.store(0, std::sync::atomic::Ordering::Relaxed);
    UWF_CAPABILITY_CACHE.store(0, std::sync::atomic::Ordering::Relaxed);
    if enabled {
        // Ensure C: and the client data exclusion exist before turning the filter on, otherwise
        // UWF boots with "Filter state: ON" and zero protected volumes (silent no-op freeze).
        if let Err(e) = run_uwf_idempotent(&["volume", "protect", "C:"]) {
            if is_uwf_missing(&e) {
                return Err("UWF özelliği kapalı. Önce Ayarlar → Dondurma ekranından 'UWF Kur' (freeze setup) çalıştırın.".into());
            }
            return Err(e);
        }
        run_uwf_idempotent(&["file", "add-exclusion", r"C:\ProgramData\ELabIstemci"])?;
    }
    let verb = if enabled { "enable" } else { "disable" };
    if let Err(e) = run_bin("uwfmgr.exe", &["filter", verb]) {
        if is_uwf_missing(&e) {
            return Err("UWF özelliği kapalı. Önce Ayarlar → Dondurma ekranından 'UWF Kur' (freeze setup) çalıştırın.".into());
        }
        return Err(e);
    }
    if reboot {
        crate::win::initiate_forced_power(elab_proto::messages::PowerKind::Reboot)?;
    }
    Ok(())
}

/// Validates a commit path: absolute drive path, no traversal, no quotes/control characters.
fn validate_commit_path(raw: &str) -> Result<String, String> {
    let p = raw.trim();
    if p.is_empty() || p.len() > 260 {
        return Err("geçersiz commit yolu".into());
    }
    if p.chars().any(|c| c.is_control() || c == '"') || p.contains("..") {
        return Err("commit yolu '..', tırnak veya kontrol karakteri içeremez".into());
    }
    let bytes = p.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || (bytes[2] != b'\\' && bytes[2] != b'/') {
        return Err("commit yolu tam sürücü yolu olmalı (ör. C:\\Veri)".into());
    }
    Ok(p.to_owned())
}

/// Validates a registry commit target: known hive prefix only, and never the hives whose
/// contents are credentials (`SAM`, `SECURITY`, `ControlSet*\Control\LSA`) — committing them
/// persists them past the overlay, which the UWF guarantee forbids (OWASP A03/A04).
fn validate_commit_reg_key(raw: &str) -> Result<String, String> {
    let rk = raw.trim();
    if rk.is_empty() || rk.len() > 260 || rk.chars().any(|c| c.is_control() || c == '"') {
        return Err("geçersiz kayıt anahtarı".into());
    }
    // Split optional `::value` suffix and collapse repeated backslashes BEFORE hive/blocklist checks
    // so `HKLM\SAM::` or `HKLM\\SAM` cannot bypass validation.
    let key_only = rk.rsplit_once("::").map_or(rk, |(k, _)| k).trim();
    let mut upper = key_only.to_ascii_uppercase();
    while upper.contains(r"\\") {
        upper = upper.replace(r"\\", r"\");
    }
    let allowed = ["HKLM\\", "HKCU\\", "HKCR\\", "HKU\\", "HKCC\\"]
        .iter()
        .any(|prefix| upper.starts_with(prefix));
    if !allowed {
        return Err("kayıt anahtarı HKLM\\, HKCU\\, HKCR\\, HKU\\ veya HKCC\\ ile başlamalı".into());
    }
    const FORBIDDEN_HIVES: &[&str] = &[
        r"HKLM\SAM",
        r"HKLM\SECURITY",
        r"HKLM\SYSTEM\CURRENTCONTROLSET\CONTROL\LSA",
    ];
    let is_controlset_lsa = upper
        .strip_prefix(r"HKLM\SYSTEM\CONTROLSET")
        .and_then(|rest| rest.split_once('\\'))
        .is_some_and(|(num, tail)| {
            !num.is_empty()
                && num.bytes().all(|b| b.is_ascii_digit())
                && (tail == r"CONTROL\LSA" || tail.starts_with(r"CONTROL\LSA\"))
        });
    if is_controlset_lsa
        || FORBIDDEN_HIVES
            .iter()
            .any(|f| upper == *f || upper.starts_with(&format!("{f}\\")))
    {
        return Err("HKLM\\SAM, HKLM\\SECURITY ve LSA kovanları commit edilemez".into());
    }
    Ok(rk.to_owned())
}

/// Commits a file path and/or registry key past the UWF overlay (`uwfmgr file|registry commit`).
/// Both parameters are validated HERE as well as in the REST layer: a compromised admin token
/// must not be able to persist arbitrary registry hives or system paths (OWASP A03/A04).
pub fn commit_uwf_target(path: Option<&str>, reg_key: Option<&str>) -> Result<(), String> {
    if path.is_none() && reg_key.is_none() {
        return Err("commit için yol veya kayıt anahtarı gerekli".into());
    }
    if let Some(p) = path {
        let p = validate_commit_path(p)?;
        run_bin("uwfmgr.exe", &["file", "commit", &p])?;
    }
    if let Some(rk) = reg_key {
        let rk = validate_commit_reg_key(rk)?;
        let (key_part, val_part) = rk.rsplit_once("::").unwrap_or((&rk, ""));
        let key_t = key_part.trim();
        let val_t = val_part.trim();
        if val_t.is_empty() {
            run_bin("uwfmgr.exe", &["registry", "commit", key_t])?;
        } else {
            run_bin("uwfmgr.exe", &["registry", "commit", key_t, val_t])?;
        }
    }
    Ok(())
}

/// Validates a Windows drive letter token like `"D:"` (A..Z followed by `:`).
fn normalize_drive_letter(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_uppercase();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_uppercase() && bytes[1] == b':' {
        Ok(trimmed)
    } else {
        Err(format!("geçersiz birim adı: {raw}"))
    }
}

/// Applies per-volume UWF protection (`uwfmgr volume protect|unprotect`) for additional internal
/// NTFS volumes (plan.md §13). Unprotecting `C:` via `freeze volumes` is forbidden (use `freeze off`).
pub fn apply_uwf_volumes(volumes: &BTreeMap<String, bool>) -> Result<String, String> {
    if volumes.is_empty() {
        return Err("en az bir birim belirtilmelidir".into());
    }
    let mut updated = Vec::with_capacity(volumes.len());
    for (raw_vol, &protect) in volumes {
        let vol = normalize_drive_letter(raw_vol)?;
        if vol == "C:" && !protect {
            return Err("C: koruması freeze volumes ile kapatılamaz; freeze off kullanın".into());
        }
        let verb = if protect { "protect" } else { "unprotect" };
        run_bin("uwfmgr.exe", &["volume", verb, &vol])?;
        updated.push(format!("{vol}={}", if protect { "donuk" } else { "acik" }));
    }
    Ok(format!("birimler güncellendi (sonraki açılışta etkin): {}", updated.join(", ")))
}

/// Adds or removes a UWF file/folder exclusion (`uwfmgr file add-exclusion|remove-exclusion`).
/// Rejects empty, relative, traversal (`..`), or control-character paths (OWASP A03/A04).
pub fn apply_uwf_exclusion(add: bool, raw_path: &str) -> Result<String, String> {
    let p = raw_path.trim();
    if p.is_empty() || p.len() > 260 || p.chars().any(|c| c.is_control() || c == '"') {
        return Err("geçersiz istisna yolu".into());
    }
    if p.contains("..") {
        return Err("istisna yolunda '..' kullanılamaz".into());
    }
    let bytes = p.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || (bytes[2] != b'\\' && bytes[2] != b'/') {
        return Err("istisna yolu tam sürücü yolu olmalı (ör. C:\\Veri)".into());
    }
    let verb = if add { "add-exclusion" } else { "remove-exclusion" };
    run_bin("uwfmgr.exe", &["file", verb, p])?;
    Ok(if add {
        format!("istisna eklendi (sonraki açılışta etkin): {p}")
    } else {
        format!("istisna kaldırıldı (sonraki açılışta etkin): {p}")
    })
}

fn is_uwf_missing(e: &str) -> bool {
    e.contains("program not found") || e.contains("cannot find the file") || e.contains("bulunamıyor")
}

/// What [`execute_freeze_teardown`] really undid, and every step that failed.
pub struct TeardownOutcome {
    pub internet_open: bool,
    pub sites_open: bool,
    pub usb_open: bool,
    pub filter_off: bool,
    pub errors: Vec<String>,
}

/// Full Phase 2 + Phase 3 teardown: clears WFP rules, restores original `hosts`, unblocks USB,
/// restores `Winlogon\Shell`, and disables the UWF filter (plan.md §13). One failing step does
/// not keep the others from running.
pub fn execute_freeze_teardown(store: &ClientStore) -> TeardownOutcome {
    let mut errors = Vec::new();
    let mut step = |name: &str, res: Result<(), String>| {
        if let Err(e) = &res {
            errors.push(format!("{name}: {e}"));
        }
        res.is_ok()
    };
    let internet_open = step("internet", remove_wan_block_rules());
    let sites_open = step("hosts", restore_original_hosts(store));
    let usb_open = step("USB", set_usb_storage_blocked(false));
    step("kabuk", restore_winlogon_shell());
    let filter = match run_bin("uwfmgr.exe", &["filter", "disable"]) {
        // No UWF on this PC: there is no filter to switch off.
        Err(e) if !is_uwf_missing(&e) => Err(e),
        _ => Ok(()),
    };
    let filter_off = step("UWF", filter);
    TeardownOutcome { internet_open, sites_open, usb_open, filter_off, errors }
}

/// Re-enforces persisted Phase 3 restrictions (USB, WAN WFP, hosts) immediately at service start
/// so student PCs obey teacher policy even before reconnecting to the teacher server (plan.md §13).
pub fn reapply_persisted_restrictions(store: &ClientStore, cfg: &ClientConfig) {
    // Reconcile both directions so a flag cleared while the teacher was offline is really undone.
    let _ = set_usb_storage_blocked(cfg.usb_blocked);
    if cfg.internet_blocked && !cfg.teacher_ip.trim().is_empty() {
        let _ = apply_wan_block_rules(&cfg.teacher_ip, cfg.proxy_addr.as_deref());
    } else {
        let _ = remove_wan_block_rules();
    }
    if cfg.sites_enabled && !cfg.blocked_sites.is_empty() {
        let _ = apply_blocked_sites(store, true, &cfg.blocked_sites);
    } else if store.dir.join("hosts.orijinal").exists() {
        // Restore the original hosts only when a backup exists; never snapshot a possibly
        // student-tampered hosts file at boot just because sites are disabled.
        let _ = apply_blocked_sites(store, false, &[]);
    }
}

/// Thresholds and size for the Disk overlay (plan.md §13: 8 GB, %70 / %90).
pub const OVERLAY_MAX_MB: u32 = 8192;
const UWF_FILTER_STATE_KEYS: [&str; 2] = ["filter state", "filtre durumu"];
const UWF_OVERLAY_USED_KEYS: [&str; 2] = ["overlay consumption", "kaplama tüketimi"];

/// `uwfmgr` is localized: English builds print `ON`/`OFF`, Turkish builds `Açık`/`Kapalı`.
fn uwf_on_off(value: &str) -> Option<bool> {
    let v = value.trim().to_lowercase();
    if v.starts_with("on") || v.starts_with("aç") || v.starts_with("ac") {
        Some(true)
    } else if v.starts_with("off") || v.starts_with("kap") {
        Some(false)
    } else {
        None
    }
}

/// Splits `"  Filter state:   ON"` into the localized label and its value. Slicing happens on
/// the original line (never on a lowercased copy) so no byte offsets can go out of range.
fn localized_value<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
    let (label, value) = line.split_once(':')?;
    // "İ" lowercases to "i" + U+0307; drop the combining dot so ALL-CAPS Turkish labels match.
    let label = label.trim().to_lowercase().replace('\u{307}', "");
    keys.iter().any(|k| label == *k).then_some(value)
}

/// Parses `uwfmgr get-config`: the first filter-state line is the current session, the second
/// the next session. Accepts English and Turkish output. `None` when UWF is not installed.
pub fn parse_uwf_filter_state(out: &str) -> Option<(bool, bool)> {
    let states: Vec<bool> = out
        .lines()
        .filter_map(|l| uwf_on_off(localized_value(l, &UWF_FILTER_STATE_KEYS)?))
        .collect();
    match states.as_slice() {
        [] => None,
        [cur] => Some((*cur, *cur)),
        [cur, next, ..] => Some((*cur, *next)),
    }
}

/// `Overlay consumption: 123 MB` / `Kaplama tüketimi: 123 MB` → 123.
pub fn parse_uwf_overlay_used_mb(out: &str) -> Option<u32> {
    out.lines().find_map(|l| {
        let value = localized_value(l, &UWF_OVERLAY_USED_KEYS)?;
        let digits: String = value.trim().chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok()
    })
}

/// Live UWF state from the WMI provider `root\standardcimv2\embedded` (language independent;
/// `uwfmgr` text is not). Returns `(current, next, used_mb, max_mb)`, `None` when unavailable.
fn wmi_uwf_state() -> Option<(bool, bool, Option<u32>, Option<u32>)> {
    // Constant script: no value is interpolated into it, so there is nothing to escape (A03).
    const SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
try {
  $f = Get-CimInstance -Namespace 'root/standardcimv2/embedded' -ClassName UWF_Filter
  'CUR=' + [int]$f.CurrentEnabled
  'NEXT=' + [int]$f.NextEnabled
} catch { exit 3 }
try {
  $o = Get-CimInstance -Namespace 'root/standardcimv2/embedded' -ClassName UWF_Overlay
  if ($o) {
    'USED=' + [int](($o | Measure-Object -Property OverlayConsumption -Sum).Sum)
  }
} catch { }
# MaximumSize lives on UWF_OverlayConfig, NOT on UWF_Overlay ('MAX=0' would fake a 0 MB budget).
try {
  $c = Get-CimInstance -Namespace 'root/standardcimv2/embedded' -ClassName UWF_OverlayConfig
  if ($c) { 'MAX=' + [int](($c | Select-Object -First 1).MaximumSize) }
} catch { }
"#;
    parse_wmi_uwf_state(&run_ps(SCRIPT).ok()?)
}

fn parse_wmi_uwf_state(out: &str) -> Option<(bool, bool, Option<u32>, Option<u32>)> {
    let (mut cur, mut next, mut used, mut max) = (None, None, None, None);
    for line in out.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("CUR=") {
            cur = Some(v.trim() == "1");
        } else if let Some(v) = line.strip_prefix("NEXT=") {
            next = Some(v.trim() == "1");
        } else if let Some(v) = line.strip_prefix("USED=") {
            used = v.trim().parse::<u32>().ok();
        } else if let Some(v) = line.strip_prefix("MAX=") {
            // A missing WMI value prints as 0; 0 MB is never a real overlay budget.
            max = v.trim().parse::<u32>().ok().filter(|&v| v > 0);
        }
    }
    Some((cur?, next?, used, max))
}

/// Cached when neither `uwfmgr.exe` nor the UWF WMI provider exists on this host (e.g. Win11 Pro)
/// so the 15-second telemetry loop does not spawn `powershell.exe` every 15 seconds. Reset on
/// `FreezeSetup` / `FreezeSet`.
static UWF_ABSENT_CACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Telemetry rounds in a row in which the UWF state could not be read.
static UWF_FAILED_ROUNDS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Windows editions without UWF can still ship `uwfmgr.exe` (it prints nothing), and every failed
/// read costs a PowerShell start. After five minutes (a slow boot is over by then) ask only every
/// five minutes instead of every 15 s.
fn uwf_read_due(failed_rounds: u32) -> bool {
    failed_rounds < 20 || failed_rounds.is_multiple_of(20)
}

/// 0 = unknown, 1 = unsupported (Pro/Home), 2 = supported but feature disabled (Education), 3 = enabled.
static UWF_CAPABILITY_CACHE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Checks once whether `Client-UnifiedWriteFilter` optional feature exists on this Windows edition.
/// Returns `(supported, uwf_enabled)` without spawning PowerShell repeatedly in the 15 s telemetry loop.
fn cached_uwf_capability_when_absent() -> (bool, bool) {
    match UWF_CAPABILITY_CACHE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return (false, false),
        2 => return (true, false),
        3 => return (true, true),
        _ => {}
    }
    let script = r#"$ed = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -ErrorAction SilentlyContinue).EditionID
$ok = @('Education','EducationN','Enterprise','EnterpriseN','EnterpriseS','IoTEnterprise','IoTEnterpriseS') -contains [string]$ed
if (-not $ok) { 'UNSUPPORTED'; exit 0 }
$f = Get-WindowsOptionalFeature -Online -FeatureName Client-UnifiedWriteFilter -ErrorAction SilentlyContinue
if (-not $f) { 'UNSUPPORTED' } elseif ($f.State -eq 'Enabled') { 'ENABLED' } else { 'DISABLED' }"#;
    let state = match run_ps(script).map(|s| s.trim().to_owned()) {
        Ok(s) if s.ends_with("ENABLED") => 3,
        Ok(s) if s.ends_with("DISABLED") => 2,
        Ok(s) if s.ends_with("UNSUPPORTED") => 1,
        // Transient PowerShell/WMI error at early boot: do NOT poison the cache permanently.
        _ => return (false, false),
    };
    UWF_CAPABILITY_CACHE.store(state, std::sync::atomic::Ordering::Relaxed);
    match state {
        3 => (true, true),
        2 => (true, false),
        _ => (false, false),
    }
}

/// Extracts actually protected drive letters (e.g. `["C:"]`) from the Current Session
/// `VOLUME SETTINGS` section of `uwfmgr get-config`. Returns empty when no volume is protected.
pub fn parse_uwf_protected_volumes(out: &str) -> Vec<String> {
    let mut in_volumes = false;
    let mut vols = Vec::new();
    for raw in out.lines() {
        let line = raw.trim();
        // Strip Turkish combining dot (`\u{0307}`) produced by `İ`.to_lowercase() so both
        // English and Turkish (mixed-case or ALL-CAPS) headers match reliably.
        let lower: String = line.to_lowercase().chars().filter(|&c| c != '\u{0307}').collect();
        if lower.starts_with("next session") || lower.starts_with("sonraki oturum") {
            break;
        }
        if lower.contains("volume settings") || lower.contains("birim ayarları") {
            in_volumes = true;
            continue;
        }
        if in_volumes && (lower.contains("registry exclusions") || lower.contains("kayıt defteri")) {
            break;
        }
        if !in_volumes {
            continue;
        }
        // Matches lines like `Volume 1234-... [C:]`
        if let Some(start) = line.find('[')
            && let Some(end_rel) = line[start + 1..].find(']')
        {
            let inner = line[start + 1..start + 1 + end_rel].trim();
            if inner.len() == 2
                && inner.as_bytes()[0].is_ascii_alphabetic()
                && inner.as_bytes()[1] == b':'
            {
                let drive = inner.to_ascii_uppercase();
                if !vols.contains(&drive) {
                    vols.push(drive);
                }
            }
        }
    }
    vols
}

/// Queries currently protected UWF drive letters from WMI (`UWF_Volume`) as a locale-independent
/// fallback when `uwfmgr.exe` text parsing is unavailable.
fn wmi_uwf_protected_volumes() -> Vec<String> {
    const SCRIPT: &str = r#"$ErrorActionPreference='SilentlyContinue'
Get-CimInstance -Namespace 'root/standardcimv2/embedded' -ClassName UWF_Volume |
  Where-Object { $_.CurrentSession -and $_.Protected -and $_.DriveLetter } |
  ForEach-Object { [string]$_.DriveLetter }"#;
    let Ok(out) = run_ps(SCRIPT) else {
        return Vec::new();
    };
    let mut vols = Vec::new();
    for line in out.lines() {
        let s = line.trim();
        if s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
            let d = s.to_ascii_uppercase();
            if !vols.contains(&d) {
                vols.push(d);
            }
        }
    }
    vols
}

/// Current UWF state: fast native `uwfmgr.exe get-config` first (avoids spawning `powershell.exe`
/// every 15 s), falling back to WMI for localized outputs where text parsing fails.
fn live_uwf_state() -> Option<(bool, bool, u32, u32, Vec<String>)> {
    if UWF_ABSENT_CACHED.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    if let Ok(out) = run_bin("uwfmgr.exe", &["get-config"])
        && let Some((cur, next)) = parse_uwf_filter_state(&out)
    {
        let used = parse_uwf_overlay_used_mb(&out)
            .or_else(|| {
                if cur {
                    run_bin("uwfmgr.exe", &["overlay", "get-consumption"])
                        .ok()
                        .and_then(|c| parse_uwf_overlay_used_mb(&c))
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let vols = parse_uwf_protected_volumes(&out);
        return Some((cur, next, used, OVERLAY_MAX_MB, vols));
    }
    if let Some((cur, next, used, max)) = wmi_uwf_state() {
        let vols = if cur { wmi_uwf_protected_volumes() } else { Vec::new() };
        return Some((cur, next, used.unwrap_or(0), max.unwrap_or(OVERLAY_MAX_MB), vols));
    }
    // Only cache UWF as absent when `uwfmgr.exe` is genuinely not installed on disk;
    // a transient early-boot WMI failure must never permanently poison UWF detection.
    if !Path::new(r"C:\Windows\System32\uwfmgr.exe").exists() {
        UWF_ABSENT_CACHED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    None
}

/// Returns `true` when UWF is currently active in this boot session (WMI primary + localized fallback).
pub fn is_uwf_currently_enabled() -> bool {
    live_uwf_state().is_some_and(|(cur, _, _, _, _)| cur)
}

static CANARY_STATUS: std::sync::Mutex<CanaryStatus> = std::sync::Mutex::new(CanaryStatus::Unknown);

fn current_boot_epoch_secs() -> Option<i64> {
    let out = run_ps("[int64]([DateTimeOffset]::new((Get-CimInstance Win32_OperatingSystem).LastBootUpTime).ToUnixTimeSeconds())").ok()?;
    out.trim().parse::<i64>().ok()
}

/// Must run once at service start. With UWF active, a canary left over from a PREVIOUS boot
/// means writes to C: survived a restart → freeze is broken (`Fail`). If the canary carries the
/// current boot timestamp (service restart within the same boot), it is NOT a tamper failure.
pub fn canary_boot_check() {
    let status = match live_uwf_state() {
        Some((true, _, _, _, ref vols)) if !vols.is_empty() => {
            let cur_boot = current_boot_epoch_secs();
            let st = if Path::new(CANARY_PATH).exists() {
                let prev_boot = fs::read_to_string(CANARY_PATH)
                    .ok()
                    .and_then(|s| s.trim().parse::<i64>().ok());
                match (prev_boot, cur_boot) {
                    (Some(p), Some(c)) if (c - p).abs() <= 120 => CanaryStatus::Ok,
                    _ => CanaryStatus::Fail,
                }
            } else {
                CanaryStatus::Ok
            };
            let body = cur_boot
                .map(|b| b.to_string())
                .unwrap_or_else(|| "elab-canary".to_owned());
            let _ = fs::write(CANARY_PATH, body);
            st
        }
        _ => {
            let _ = fs::remove_file(CANARY_PATH);
            CanaryStatus::Unknown
        }
    };
    if let Ok(mut g) = CANARY_STATUS.lock() {
        *g = status;
    }
}

/// Queries live UWF status. `intent_next` is the teacher-requested next-boot state; a
/// mismatch is reported as `authorized = false` (someone changed UWF outside ELab).
pub fn query_freeze_summary(intent_next: Option<bool>) -> FreezeSummary {
    let failed = UWF_FAILED_ROUNDS.load(std::sync::atomic::Ordering::Relaxed);
    let live = if uwf_read_due(failed) { live_uwf_state() } else { None };
    let failed = if live.is_some() { 0 } else { failed.saturating_add(1) };
    UWF_FAILED_ROUNDS.store(failed, std::sync::atomic::Ordering::Relaxed);
    let (supported, uwf_enabled) = if live.is_some() {
        UWF_CAPABILITY_CACHE.store(3, std::sync::atomic::Ordering::Relaxed);
        (true, true)
    } else {
        cached_uwf_capability_when_absent()
    };
    let (current_enabled, next_enabled, overlay_used_mb, overlay_max_mb, protected_volumes) =
        live.unwrap_or((false, false, 0, OVERLAY_MAX_MB, Vec::new()));
    let canary = if current_enabled && !protected_volumes.is_empty() {
        CANARY_STATUS.lock().map(|g| *g).unwrap_or(CanaryStatus::Unknown)
    } else {
        CanaryStatus::Unknown
    };
    FreezeSummary {
        supported,
        uwf_enabled,
        current_enabled,
        next_enabled,
        authorized: intent_next.is_none_or(|want| want == next_enabled),
        canary,
        protected_volumes,
        overlay_used_mb,
        overlay_max_mb,
    }
}

/// Phase 3 USB mass-storage block/unblock (HID keyboard/mouse/headset untouched).
pub fn set_usb_storage_blocked(blocked: bool) -> Result<(), String> {
    let start_val = if blocked { "4" } else { "3" };
    let policy_val = if blocked { "1" } else { "0" };
    for svc in [
        r"HKLM\SYSTEM\CurrentControlSet\Services\USBSTOR",
        r"HKLM\SYSTEM\CurrentControlSet\Services\UASPStor",
    ] {
        run_bin("reg.exe", &["add", svc, "/v", "Start", "/t", "REG_DWORD", "/d", start_val, "/f"])?;
    }
    run_bin(
        "reg.exe",
        &[
            "add",
            r"HKLM\SOFTWARE\Policies\Microsoft\Windows\RemovableStorageDevices\{53f5630d-b6bf-11d0-94f2-00a0c91efb8b}",
            "/v",
            "Deny_All",
            "/t",
            "REG_DWORD",
            "/d",
            policy_val,
            "/f",
        ],
    )?;
    Ok(())
}

/// Phase 3 WAN-only internet block using real Windows Filtering Platform (WFP) 4-tier weights
/// (`FwpmEngineOpen0` + fixed GUID sublayer/provider — LAN & teacher PC remain reachable!).
pub fn apply_wan_block_rules(teacher_ip: &str, proxy_addr: Option<&str>) -> Result<(), String> {
    crate::win::apply_wfp_wan_block(teacher_ip, proxy_addr)
}

/// Purges all ELab WFP filters, sublayer, and provider deterministically by fixed GUID.
pub fn remove_wan_block_rules() -> Result<(), String> {
    crate::win::remove_wfp_wan_block()
}

/// 15-second tamper watchdog for USB storage block (`USBSTOR` Start != 4 -> restore & report).
/// Reads the registry value directly via Win32 `RegGetValueW` (zero subprocess spawns).
pub fn verify_and_restore_usb_if_tampered(cfg: &ClientConfig) -> bool {
    if !cfg.usb_blocked {
        return true;
    }
    if !crate::win::is_usbstor_disabled() {
        let _ = set_usb_storage_blocked(true);
        return false;
    }
    true
}

/// 15-second tamper watchdog for WFP WAN block (missing fixed GUID sublayer -> restore & report).
pub fn verify_and_restore_wfp_if_tampered(cfg: &ClientConfig) -> bool {
    if !cfg.internet_blocked {
        return true;
    }
    if !crate::win::is_wfp_wan_block_active() {
        let _ = apply_wan_block_rules(&cfg.teacher_ip, cfg.proxy_addr.as_deref());
        return false;
    }
    true
}

/// Phase 3 hosts-based site blocking with `hosts.orijinal` backup, UWF file commit, and DNS flush.
pub fn apply_blocked_sites(store: &ClientStore, enabled: bool, domains: &[String]) -> Result<(), String> {
    let orig_path = store.dir.join("hosts.orijinal");
    if !orig_path.exists() {
        // No silent fallback: if the real hosts file cannot be read there is no safe backup, so the
        // hosts file must not be touched at all (OWASP A04, plan.md §5.6).
        let existing = fs::read_to_string(HOSTS_PATH)
            .map_err(|e| format!("hosts okunamadı, yedek alınmadı: {e}"))?;
        crate::state::write_atomic(&orig_path, existing.as_bytes())
            .map_err(|e| format!("hosts.orijinal yazılamadı: {e}"))?;
    }
    let orig =
        fs::read_to_string(&orig_path).map_err(|e| format!("hosts.orijinal okunamadı: {e}"))?;
    let content = if enabled {
        build_hosts_content(&orig, domains).map_err(|e| e.to_string())?
    } else {
        orig
    };
    // Resolve newly blocked names BEFORE rewriting hosts: afterwards they resolve to 0.0.0.0, and
    // we need the real addresses open tabs are still connected to.
    let cut_ips = if enabled {
        let current = fs::read_to_string(HOSTS_PATH).unwrap_or_default();
        resolve_ipv4_bounded(&newly_blocked_names(&current, domains))
    } else {
        std::collections::HashSet::new()
    };
    fs::write(HOSTS_PATH, content).map_err(|e| format!("hosts yazılamadı: {e}"))?;
    let _ = run_bin("uwfmgr.exe", &["file", "commit", HOSTS_PATH]);
    let _ = run_bin("ipconfig.exe", &["/flushdns"]);
    crate::win::set_browser_site_block_policies(enabled);
    // Open tabs reconnect, re-resolve through hosts and hit 0.0.0.0 — no browser restart needed.
    // Other sites sharing the same CDN address reconnect transparently.
    crate::win::close_tcp_connections_to(&cut_ips);
    Ok(())
}

/// Upper bounds for the pre-block lookup: a long list must not stall the command.
const CUT_RESOLVE_MAX_NAMES: usize = 128;
const CUT_RESOLVE_WORKERS: usize = 16;
const CUT_RESOLVE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

/// IPv4 addresses the names currently resolve to (system resolver, so the cached answer the
/// browser used). Parallel, capped, and bounded by a deadline; lookups still running after it are
/// abandoned and their results ignored. Best effort: failures only mean a tab needs a reload.
fn resolve_ipv4_bounded(names: &[String]) -> std::collections::HashSet<std::net::Ipv4Addr> {
    use std::net::{SocketAddr, ToSocketAddrs};
    let names: Vec<String> = names.iter().take(CUT_RESOLVE_MAX_NAMES).cloned().collect();
    let mut out = std::collections::HashSet::new();
    if names.is_empty() {
        return out;
    }
    let (tx, rx) = std::sync::mpsc::channel::<Vec<std::net::Ipv4Addr>>();
    let chunk = names.len().div_ceil(CUT_RESOLVE_WORKERS);
    for part in names.chunks(chunk) {
        let part = part.to_vec();
        let tx = tx.clone();
        std::thread::spawn(move || {
            for name in part {
                let v4 = (name.as_str(), 443)
                    .to_socket_addrs()
                    .map(|it| {
                        it.filter_map(|a| match a {
                            SocketAddr::V4(v) => Some(*v.ip()),
                            SocketAddr::V6(_) => None,
                        })
                        .collect()
                    })
                    .unwrap_or_default();
                if tx.send(v4).is_err() {
                    return;
                }
            }
        });
    }
    drop(tx);
    let deadline = std::time::Instant::now() + CUT_RESOLVE_DEADLINE;
    for _ in 0..names.len() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(v) => out.extend(v.into_iter().filter(|ip| !ip.is_unspecified() && !ip.is_loopback())),
            Err(_) => break,
        }
    }
    out
}

pub fn restore_original_hosts(store: &ClientStore) -> Result<(), String> {
    apply_blocked_sites(store, false, &[])
}

pub fn verify_and_restore_hosts_if_tampered(store: &ClientStore, cfg: &ClientConfig) -> bool {
    if !cfg.sites_enabled {
        return true;
    }
    let orig = fs::read_to_string(store.dir.join("hosts.orijinal")).unwrap_or_default();
    let cur = fs::read_to_string(HOSTS_PATH).unwrap_or_default();
    if !hosts_matches_expected(&cur, &orig, &cfg.blocked_sites) {
        let _ = apply_blocked_sites(store, true, &cfg.blocked_sites);
        return false;
    }
    true
}

/// Clears student folder `O:\` contents safely without deleting the volume root itself.
/// Windows `FILE_ATTRIBUTE_REPARSE_POINT` (symlinks and junctions both carry it).
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// True for symlinks/junctions and for entries whose metadata cannot be read: a recursive
/// delete must never follow a reparse point a student created inside `O:`.
pub(crate) fn is_reparse_point(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            }
            #[cfg(not(windows))]
            {
                meta.file_type().is_symlink()
            }
        }
        Err(_) => true,
    }
}

pub fn clear_student_folder() -> Result<(), String> {
    let root = Path::new(r"O:\");
    if !root.exists() {
        return Ok(());
    }
    let mut failures = 0usize;
    let mut first_err: Option<String> = None;
    for entry in fs::read_dir(root).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('$') || n == "System Volume Information") {
            continue;
        }
        let res = if is_reparse_point(&p) {
            // Remove the link itself (never its target): remove_dir_all would recurse into it.
            fs::remove_dir(&p).or_else(|_| fs::remove_file(&p))
        } else if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        if let Err(e) = res {
            failures += 1;
            first_err.get_or_insert_with(|| format!("{}: {e}", p.display()));
        }
    }
    match first_err {
        None => Ok(()),
        Some(e) => Err(format!("{failures} öğe silinemedi (ilki {e})")),
    }
}

/// Temporary `Winlogon\Shell` swap to the updating screen with `update.json` rollback safety net (plan.md §10).
pub fn set_updating_shell(exe_path: &Path) -> Result<(), String> {
    let shell_val = format!("\"{}\" ui --updating", exe_path.display());
    run_bin(
        "reg.exe",
        &[
            "add",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon",
            "/v",
            "Shell",
            "/t",
            "REG_SZ",
            "/d",
            &shell_val,
            "/f",
        ],
    )?;
    Ok(())
}

pub fn restore_winlogon_shell() -> Result<(), String> {
    run_bin(
        "reg.exe",
        &[
            "add",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon",
            "/v",
            "Shell",
            "/t",
            "REG_SZ",
            "/d",
            "explorer.exe",
            "/f",
        ],
    )?;
    Ok(())
}

/// Called on every service startup (before connecting): drives a pending signed update
/// through its `update.json` phases and enforces the 10-minute safety net (plan.md §8.1).
pub fn check_and_rollback_stale_update(store: &ClientStore, now_unix: i64) {
    if let Some(msg) = crate::update_flow::resume_on_boot(store, now_unix) {
        eprintln!("ELab güncelleme: {msg}");
    }
}

/// Creates `dir` component by component, refusing to walk through — or create under — an existing
/// reparse point: the client runs as SYSTEM, so a student-planted junction must never redirect the
/// write (plan.md §13, OWASP A01/A03).
fn create_dir_all_checked(dir: &Path) -> Result<(), String> {
    use std::path::Component;
    let mut cur = std::path::PathBuf::new();
    for comp in dir.components() {
        match comp {
            // `Prefix("C:")` and `RootDir` are not real entries: pushing them only accumulates the
            // path (`C:` alone can be neither stated nor created on Windows).
            Component::Prefix(_) | Component::RootDir => {
                cur.push(comp);
                continue;
            }
            Component::CurDir => continue,
            Component::ParentDir => return Err("hedef yolda .. reddedildi".into()),
            Component::Normal(_) => {}
        }
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                let reparse = {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        meta.file_type().is_symlink()
                            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                    }
                    #[cfg(not(windows))]
                    {
                        meta.file_type().is_symlink()
                    }
                };
                if reparse {
                    return Err(format!("hedef klasör reparse noktası: {}", cur.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("hedef klasör değil: {}", cur.display()));
                }
            }
            Err(_) => {
                fs::create_dir(&cur)
                    .map_err(|e| format!("klasör oluşturulamadı {}: {e}", cur.display()))?;
            }
        }
    }
    Ok(())
}

/// Opens `target_dir\\rel_path` for writing. `create_dir_all_checked` refuses links on the way;
/// `win::safe_fs` then proves on the opened temp file, before one byte is written, that it really
/// lies under `target_dir` even if a folder was swapped in the meantime.
#[cfg(windows)]
pub fn open_received_file(
    target_dir: &str,
    rel_path: &str,
    policy: elab_proto::messages::OverwritePolicy,
) -> Result<Option<crate::win::safe_fs::Incoming>, String> {
    ensure_not_system_folder(target_dir).map_err(|e| e.to_string())?;
    elab_proto::validate::validate_relative_path(rel_path).map_err(|e| e.to_string())?;
    // `components()` normalizes repeated and trailing separators for the comparison below.
    let root: std::path::PathBuf = Path::new(target_dir).components().collect();
    let dest = root.join(rel_path);
    let parent = dest.parent().ok_or_else(|| "hedef klasör yok".to_string())?;
    let file_name = dest.file_name().and_then(|n| n.to_str()).ok_or_else(|| "hedef dosya adı yok".to_string())?;
    create_dir_all_checked(parent)?;
    crate::win::safe_fs::remove_leftovers(parent);
    crate::win::safe_fs::Incoming::create(parent, file_name, &root, policy)
}

/// Why `bytes` more do not fit on the drive of `target_dir`. On a frozen drive everything written
/// goes to the UWF overlay in memory; a full overlay brings Windows down, so part of it stays free.
#[cfg(windows)]
pub fn no_room_for(target_dir: &str, bytes: u64) -> Option<String> {
    /// Smaller deliveries are written as ever; asking UWF costs a process start.
    const ASK_UWF_FROM: u64 = 64 * MB;
    const MB: u64 = 1024 * 1024;
    let free = crate::win::safe_fs::free_bytes(Path::new(target_dir));
    if let Some(free) = free.filter(|&f| f < bytes) {
        return Some(format!("diskte yer yok ({} MB gerekli, {} MB boş)", bytes.div_ceil(MB), free / MB));
    }
    if bytes < ASK_UWF_FROM {
        return None;
    }
    let (frozen, _, used, max, volumes) = live_uwf_state()?;
    let left = overlay_room_mb(target_dir, frozen, used, max, &volumes)?;
    (bytes.div_ceil(MB) > left)
        .then(|| format!("dondurulmuş diskte yer yok ({} MB gerekli, {left} MB boş)", bytes.div_ceil(MB)))
}

/// MB that may still be written to the drive of `path`; `None` when it is not frozen.
fn overlay_room_mb(path: &str, frozen: bool, used: u32, max: u32, volumes: &[String]) -> Option<u64> {
    const KEEP_FREE_MB: u32 = 1024;
    // No volume listed although the filter runs: the list could not be read.
    let hit = volumes.is_empty() || volumes.iter().any(|v| path.get(..2).is_some_and(|d| d.eq_ignore_ascii_case(v)));
    (frozen && hit).then(|| u64::from(max.saturating_sub(used).saturating_sub(KEEP_FREE_MB)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_uwf_state_is_asked_for_less_often_but_never_given_up() {
        assert!((0..20).all(uwf_read_due), "a slow boot must not delay the state");
        let later: Vec<u32> = (20..=80).filter(|&n| uwf_read_due(n)).collect();
        assert_eq!(later, [20, 40, 60, 80]);
    }

    #[test]
    fn a_frozen_drive_takes_only_what_the_overlay_can_hold() {
        let frozen = |path, used, volumes: &[&str]| {
            let volumes: Vec<String> = volumes.iter().map(|v| (*v).into()).collect();
            overlay_room_mb(path, true, used, 8192, &volumes)
        };
        assert_eq!(frozen(r"c:\Users\a", 1000, &["C:"]), Some(6168));
        assert_eq!(frozen(r"C:\Users\a", 8000, &["C:"]), Some(0));
        assert_eq!(frozen(r"D:\Ders", 1000, &["C:"]), None);
        assert_eq!(frozen(r"D:\Ders", 1000, &[]), Some(6168), "unknown counts as frozen");
        assert_eq!(overlay_room_mb(r"C:\Users\a", false, 0, 8192, &["C:".into()]), None);
    }

    #[test]
    fn commit_target_rejects_traversal_and_credential_hives() {
        assert!(validate_commit_path(r"C:\Veri").is_ok());
        assert!(validate_commit_path(r"C:\Veri\Alt").is_ok());
        assert!(validate_commit_path(r"Veri").is_err()); // relative
        assert!(validate_commit_path(r"C:..\Windows").is_err()); // traversal
        assert!(validate_commit_path(r"C:\Veri\").is_ok());
        assert!(validate_commit_path("C:\\Veri\"Kotu\"").is_err()); // quote
        assert!(validate_commit_reg_key(r"HKLM\SOFTWARE\Okul").is_ok());
        assert!(validate_commit_reg_key(r"HKCU\Software\Okul").is_ok());
        assert!(validate_commit_reg_key(r"SOFTWARE\Okul").is_err());
        assert!(validate_commit_reg_key(r"HKLM\SAM").is_err());
        assert!(validate_commit_reg_key(r"HKLM\SAM\Domains").is_err());
        assert!(validate_commit_reg_key(r"HKLM\SECURITY").is_err());
        // Both parameters missing is a caller bug, not a silent no-op.
        assert!(commit_uwf_target(None, None).is_err());
    }

    #[test]
    fn reparse_points_are_never_traversed() {
        // A missing path is treated as unsafe (skip) rather than guessed at.
        assert!(is_reparse_point(Path::new(r"Z:\yok-boyle-bir-yol-12345")));
        // A real ordinary file and directory must return `false` — otherwise a broken
        // always-true implementation would silently break `O:\` clearing and file collect.
        let dir = std::env::temp_dir().join(format!("elab-reparse-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("normal.txt");
        std::fs::write(&file, b"ok").unwrap();
        assert!(!is_reparse_point(&dir));
        assert!(!is_reparse_point(&file));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uwf_filter_state_distinguishes_current_and_next_session() {
        let out = "Current Session Settings\r\n  FILTER SETTINGS\r\n    Filter state:     OFF\r\n\r\nNext Session Settings\r\n  FILTER SETTINGS\r\n    Filter state:     ON\r\n";
        assert_eq!(parse_uwf_filter_state(out), Some((false, true)));
        assert_eq!(parse_uwf_filter_state("Filter state: ON\nFilter state: OFF"), Some((true, false)));
        assert_eq!(parse_uwf_filter_state(""), None);
    }

    #[test]
    fn uwf_parsers_accept_turkish_output() {
        // Turkish Windows: "Filtre durumu" + "Açık"/"Kapalı" instead of "Filter state" + "ON"/"OFF".
        let tr = "Geçerli Oturum Ayarları
  FİLTRE AYARLARI
    Filtre durumu:     Kapalı

Sonraki Oturum Ayarları
    Filtre durumu:     Açık
";
        assert_eq!(parse_uwf_filter_state(tr), Some((false, true)));
        assert_eq!(parse_uwf_overlay_used_mb("  Overlay consumption: 123 MB"), Some(123));
        assert_eq!(parse_uwf_overlay_used_mb("  Kaplama tüketimi: 456 MB"), Some(456));
        assert_eq!(parse_uwf_overlay_used_mb("Overlay: 1 MB"), None);
        assert_eq!(parse_uwf_filter_state("Filtre durumu: bilinmiyor"), None);
        // ALL-CAPS labels must match too ("İ" lowercases to "i" + combining dot).
        assert_eq!(
            parse_uwf_filter_state("FİLTRE DURUMU:   AÇIK\nFİLTRE DURUMU:   KAPALI"),
            Some((true, false))
        );
    }

    #[test]
    fn wmi_uwf_state_lines_are_parsed_and_incomplete_output_is_rejected() {
        assert_eq!(
            parse_wmi_uwf_state("CUR=1
NEXT=0
USED=42
MAX=8192
"),
            Some((true, false, Some(42), Some(8192)))
        );
        // Overlay fields are optional; the two filter fields are not.
        assert_eq!(parse_wmi_uwf_state("CUR=1
NEXT=1
"), Some((true, true, None, None)));
        assert_eq!(parse_wmi_uwf_state("NEXT=1
"), None);
        // 'MAX=0' (property missing → [int]$null) must not be taken as a 0 MB budget.
        assert_eq!(
            parse_wmi_uwf_state("CUR=1
NEXT=1
USED=7
MAX=0
"),
            Some((true, true, Some(7), None))
        );
        assert_eq!(parse_wmi_uwf_state(""), None);
    }
}
