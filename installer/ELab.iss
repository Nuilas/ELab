; SPDX-License-Identifier: GPL-3.0-or-later
; ELab tek kurulum dosyası (Inno Setup): Öğretmen ve Öğrenci rolleri aynı kurulumda.
; Desteklenen OS: Windows 11 (24H2/25H2/26H2+) ve Windows 10 (22H2), x64.

#define MyAppName "ELab"
#ifndef MyAppVersion
  ; Varsayılan; release.yml `ISCC /DMyAppVersion=<etiket sürümü>` ile ezer.
  #define MyAppVersion "0.1.0"
#endif
#ifndef MyAppNumVersion
  ; Dosya sürüm bilgisi yalnız sayısal olabilir; beta etiketinde (0.3.0-beta.1) "0.3.0" geçirilir.
  #define MyAppNumVersion "0.1.0"
#endif
#define MyAppURL "https://github.com/Nuilas/ELab"

[Setup]
AppId={{8D6B4A2E-9F11-4E53-A1C4-7B2E6F8D2026}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppNumVersion}
AppPublisherURL={#MyAppURL}
DefaultDirName={autopf}\ELab
; Klasör seçilemez: güncelleme hazırlık klasörü ({app}\guncelleme) ve servis ikilileri yalnız
; Program Files'ın kısıtlı ACL'ine güvenir. C:\ELab gibi bir yer standart kullanıcıya yazma
; hakkı devralır ve SYSTEM olarak çalışan dosyaları değiştirmeye açar (OWASP A01/A08).
DisableDirPage=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19045
PrivilegesRequired=admin
OutputDir=..\dist
OutputBaseFilename=ELab-Setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"

[Types]
Name: "teacher"; Description: "Öğretmen Bilgisayarı"
Name: "student"; Description: "Öğrenci Bilgisayarı"

[Components]
Name: "teacher"; Description: "Öğretmen Sunucu ve CLI"; Types: teacher
Name: "student"; Description: "Öğrenci İstemci Servisi ve Yardımcısı"; Types: student

[Files]
Source: "..\dist\ELab.exe"; DestDir: "{app}"; Components: teacher; Flags: ignoreversion restartreplace
Source: "..\dist\elabctl.exe"; DestDir: "{app}"; Components: teacher; Flags: ignoreversion
; GitHub güncelleyici servisi (ELabGuncelleyici, SYSTEM) ve öğrenci PC'lerine kendiliğinden
; dağıtılan imzalı istemci paketi (plan §8.1). Yerel derlemede paket yoksa atlanır.
Source: "..\dist\elab-updater.exe"; DestDir: "{app}"; Components: teacher; Flags: ignoreversion restartreplace
Source: "..\dist\ELab-Client-{#MyAppVersion}.epkg"; DestDir: "{app}"; DestName: "elab-client.epkg"; Components: teacher; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\dist\elab-client.exe"; DestDir: "{app}"; Components: student; Flags: ignoreversion restartreplace

[Dirs]
Name: "{commonappdata}\ELabIstemci"; Components: student
Name: "{commonappdata}\ELab"; Components: teacher

[Icons]
Name: "{autodesktop}\ELab"; Filename: "{app}\ELab.exe"; Components: teacher

[Run]
; H1/M4 (OWASP A01/A02): veri klasörlerinde özel anahtar (client.key / ca.key) ve çevrimdışı
; kaldırma sırrı durur. Öğrenci klasörü ACL'i CurStepChanged(ssPostInstall) içinde `elab-client.exe install`
; öncesinde tek seferde sıkılaştırılır. Sunucu klasörü için devralma önce SYSTEM + Administrators ile
; kesilir, öğretmen hesabı ayrı komutta eklenir.
Filename: "{sys}\icacls.exe"; Parameters: """{commonappdata}\ELab"" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F"; Components: teacher; Flags: runhidden waituntilterminated; StatusMsg: "Sunucu klasörü izinleri sıkılaştırılıyor..."
; Bilgisayar adı ile kullanıcı adı aynı olduğunda (ör. LAB5-OGRETMEN\LAB5-OGRETMEN) yalın
; `{username}` icacls tarafından bilgisayar domain SID'si olarak çözümlenip kullanıcıyı dışarıda
; bırakabilir; `domain\kullanıcı` biçimi bu çakışmayı önler.
Filename: "{sys}\icacls.exe"; Parameters: """{commonappdata}\ELab"" /grant ""{%USERDOMAIN|{computername}}\{username}:(OI)(CI)F"""; Components: teacher; Flags: runhidden waituntilterminated
; Güncelleyici servisini (yeniden) kaydet ve başlat; staging klasörü {app}\guncelleme
; Program Files altında kalır (standart kullanıcı yazamaz).
Filename: "{app}\elab-updater.exe"; Parameters: "install"; Components: teacher; Flags: runhidden waituntilterminated; StatusMsg: "Güncelleme servisi kuruluyor..."

; Öğretmen güvenlik duvarı kuralları: yalnız yerel alt ağdan 7443/tcp (mTLS/kayıt) ve 7444/udp (keşif)
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ELab-Server-TLS"""; Components: teacher; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""ELab-Server-TLS"" dir=in action=allow protocol=TCP localport=7443 remoteip=LocalSubnet program=""{app}\ELab.exe"" enable=yes"; Components: teacher; Flags: runhidden waituntilterminated; StatusMsg: "Sunucu güvenlik duvarı kuralları ekleniyor (7443/tcp)..."
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ELab-Server-Discover"""; Components: teacher; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""ELab-Server-Discover"" dir=in action=allow protocol=UDP localport=7444 remoteip=LocalSubnet program=""{app}\ELab.exe"" enable=yes"; Components: teacher; Flags: runhidden waituntilterminated; StatusMsg: "Sunucu güvenlik duvarı kuralları ekleniyor (7444/udp)..."

[UninstallRun]
Filename: "{app}\elab-updater.exe"; Parameters: "uninstall"; Components: teacher; Flags: runhidden waituntilterminated; RunOnceId: "DelUpdaterSvc"
Filename: "{sys}\sc.exe"; Parameters: "stop ELabIstemci"; Components: student; Flags: runhidden waituntilterminated; RunOnceId: "StopStudentSvc"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM elab-client.exe"; Components: student; Flags: runhidden waituntilterminated; RunOnceId: "KillStudentProc"
Filename: "{sys}\sc.exe"; Parameters: "delete ELabIstemci"; Components: student; Flags: runhidden waituntilterminated; RunOnceId: "DelStudentSvc"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ELab Ekran Yayini (7445 UDP)"""; Components: student; Flags: runhidden waituntilterminated; RunOnceId: "DelStudentFw"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ELab-Server-TLS"""; Components: teacher; Flags: runhidden waituntilterminated; RunOnceId: "DelTeacherTls"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""ELab-Server-Discover"""; Components: teacher; Flags: runhidden waituntilterminated; RunOnceId: "DelTeacherDisc"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\guncelleme"; Components: teacher

[Code]
var
  EnrollPage: TInputQueryWizardPage;
  StudentNeedsReboot: Boolean;

function NeedRestart(): Boolean;
begin
  Result := StudentNeedsReboot;
end;

function InitializeSetup(): Boolean;
var
  Ver: TWindowsVersion;
begin
  GetWindowsVersionEx(Ver);
  { Windows 10 22H2 (19045) veya Windows 11 24H2+ (26100+) kabul edilir; Win11 <=23H2 reddedilir }
  if (Ver.Build >= 22000) and (Ver.Build < 26100) then begin
    SuppressibleMsgBox('Desteklenmeyen Windows 11 derlemesi. Önce Windows 11 24H2 veya 26H2 sürümüne güncelleyin.', mbError, MB_OK, IDOK);
    Result := False;
    Exit;
  end;
  Result := True;
end;

procedure InitializeWizard();
begin
  EnrollPage := CreateInputQueryPage(
    wpSelectComponents,
    'Öğrenci Bilgisayarı Laboratuvar Kaydı',
    'Öğretmen bilgisayarındaki Kayıt Modu ekranından aldığınız bilgileri girin.',
    'Bu adım öğrenci bilgisayarını laboratuvara SPAKE2 ile güvenli biçimde kaydeder ve ELabIstemci servisini başlatır. Sessiz kurulum için /TYPE=student /COMPONENTS=student /LAB=, /CODE= ve isteğe bağlı /SERVER= parametrelerini kullanabilirsiniz.'
  );
  EnrollPage.Add('Laboratuvar adı (ör. BT Lab 1):', False);
  EnrollPage.Add('6 haneli kayıt kodu:', False);
  EnrollPage.Add('Öğretmen PC IP adresi (isteğe bağlı — boş bırakılırsa UDP keşif kullanılır):', False);

  EnrollPage.Values[0] := ExpandConstant('{param:LAB|BT Lab 1}');
  EnrollPage.Values[1] := ExpandConstant('{param:CODE|}');
  EnrollPage.Values[2] := ExpandConstant('{param:SERVER|}');
end;

function IsStudentAlreadyEnrolled(): Boolean;
begin
  Result := FileExists(ExpandConstant('{commonappdata}\ELabIstemci\client.crt'))
    and RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\ELabIstemci');
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := False;
  if PageID = EnrollPage.ID then begin
    if not WizardIsComponentSelected('student') then
      Result := True
    else if IsStudentAlreadyEnrolled() and (Trim(EnrollPage.Values[1]) = '') then
      Result := True;
  end;
end;

function IsUwfCapableEdition(Edition: String): Boolean;
begin
  Result := (CompareText(Edition, 'Education') = 0)
    or (CompareText(Edition, 'EducationN') = 0)
    or (CompareText(Edition, 'Enterprise') = 0)
    or (CompareText(Edition, 'EnterpriseN') = 0)
    or (CompareText(Edition, 'EnterpriseS') = 0)
    or (CompareText(Edition, 'IoTEnterprise') = 0)
    or (CompareText(Edition, 'IoTEnterpriseS') = 0);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Edition: String;
begin
  Result := True;
  if (CurPageID = EnrollPage.ID) and WizardIsComponentSelected('student') then begin
    if IsStudentAlreadyEnrolled() and (Trim(EnrollPage.Values[1]) = '') then
      Exit;
    if (Trim(EnrollPage.Values[0]) = '') or (Trim(EnrollPage.Values[1]) = '') then begin
      SuppressibleMsgBox('Öğrenci kurulumu için laboratuvar adı ve 6 haneli kayıt kodu gereklidir.', mbError, MB_OK, IDOK);
      Result := False;
      Exit;
    end;
    Edition := '';
    RegQueryStringValue(HKLM, 'SOFTWARE\Microsoft\Windows NT\CurrentVersion', 'EditionID', Edition);
    if not IsUwfCapableEdition(Edition) then begin
      SuppressibleMsgBox(
        'Bilgi: Bu bilgisayarda Windows "' + Edition + '" kurulu. Dondurma (UWF) özelliği yalnız Windows Education / Enterprise sürümlerinde desteklenir; diğer tüm ELab özellikleri çalışır.',
        mbInformation,
        MB_OK,
        IDOK
      );
    end;
  end;
end;

function HasStudentEnrollParams(): Boolean;
begin
  Result := (Trim(EnrollPage.Values[0]) <> '') and (Trim(EnrollPage.Values[1]) <> '');
end;

function GetStudentInstallArgs(Param: String): String;
var
  Lab, Code, Server: String;
begin
  Lab := Trim(EnrollPage.Values[0]);
  Code := Trim(EnrollPage.Values[1]);
  Server := Trim(EnrollPage.Values[2]);
  StringChangeEx(Lab, '"', '', True);
  while (Length(Lab) > 0) and (Lab[Length(Lab)] = '\') do
    Delete(Lab, Length(Lab), 1);
  StringChangeEx(Code, '"', '', True);
  StringChangeEx(Code, '\', '', True);
  StringChangeEx(Code, ' ', '', True);
  StringChangeEx(Server, '"', '', True);
  StringChangeEx(Server, '\', '', True);
  Result := 'install --lab "' + Lab + '" --code "' + Code + '"';
  if Server <> '' then
    Result := Result + ' --server "' + Server + '"';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Result := '';
  if WizardIsComponentSelected('teacher') then begin
    { Sessiz yükseltme sırasında çalışan öğretmen arayüzü `ELab.exe` ve güncelleyici servisi
      dosyalarını kilitlemesin (servis kurulumdan sonra `elab-updater.exe install` ile döner) }
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM ELab.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Exec(ExpandConstant('{sys}\sc.exe'), 'stop ELabGuncelleyici', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(1500);
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM elab-updater.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(500);
  end;
  if WizardIsComponentSelected('student') then begin
    { Yükseltme sırasında çalışan servis/yardımcı `elab-client.exe` dosyasını kilitlemesin.
      `harden_process_dacl` Administrators'tan PROCESS_TERMINATE kaldırdığı için `sc stop`
      sonrası servisin durması için 3 sn bekle (`restartreplace` de yedek olarak açık). }
    Exec(ExpandConstant('{sys}\sc.exe'), 'stop ELabIstemci', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(3000);
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM elab-client.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(500);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  Ok: Boolean;
  Edition: String;
begin
  if (CurStep = ssPostInstall) and WizardIsComponentSelected('student') then begin
    { OWASP A01/A02: client.key ve uninstall sırrı yazılmadan ÖNCE klasör ACL'ini sıkılaştır }
    Exec(
      ExpandConstant('{sys}\icacls.exe'),
      '"' + ExpandConstant('{commonappdata}\ELabIstemci') + '" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F',
      '',
      SW_HIDE,
      ewWaitUntilTerminated,
      ResultCode
    );
    if HasStudentEnrollParams() then begin
      Ok := Exec(
        ExpandConstant('{app}\elab-client.exe'),
        GetStudentInstallArgs(''),
        '',
        SW_HIDE,
        ewWaitUntilTerminated,
        ResultCode
      );
      if (not Ok) or (ResultCode <> 0) then begin
        SuppressibleMsgBox(
          'Öğrenci bilgisayarı laboratuvara kaydedilemedi (çıkış kodu: ' + IntToStr(ResultCode) +
          '). Öğretmen bilgisayarında Kayıt Modunun açık olduğunu ve 6 haneli kodun doğru olduğunu kontrol edin.',
          mbError,
          MB_OK,
          IDOK
        );
      end;
    end else begin
      { Yükseltme: kayıt parametreleri yoksa servisi tekrar başlat }
      Exec(ExpandConstant('{sys}\sc.exe'), 'start ELabIstemci', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    end;

    { UWF destekleyen Windows sürümlerinde (Education / Enterprise / IoT Enterprise) kurulum
      sırasında LabVeri + O: (VHDX) bölümünü oluştur ve UWF özelliğini etkinleştir. }
    Edition := '';
    RegQueryStringValue(HKLM, 'SOFTWARE\Microsoft\Windows NT\CurrentVersion', 'EditionID', Edition);
    if IsUwfCapableEdition(Edition) then begin
      Ok := Exec(
        ExpandConstant('{app}\elab-client.exe'),
        'freeze-setup --best-effort',
        '',
        SW_HIDE,
        ewWaitUntilTerminated,
        ResultCode
      );
      if Ok and (ResultCode = 3010) then begin
        StudentNeedsReboot := True;
      end else if (not Ok) or (ResultCode <> 0) then begin
        SuppressibleMsgBox(
          'UWF ve O: öğrenci bölümü kurulumu tamamlanamadı (çıkış kodu: ' + IntToStr(ResultCode) +
          '). Kurulum sonrası öğretmen konsolundan Dondurma & O: ekranından tekrar deneyebilirsiniz.',
          mbInformation,
          MB_OK,
          IDOK
        );
      end;
    end;
  end;
end;
