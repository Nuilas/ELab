// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 2 UWF freeze planner, edition guard, corrected disk-shrink order,
//! setup-only `O:` VHDX sizing, and `%ProgramData%\ELabIstemci\` persistence guard.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const PAGEFILE_DISABLE_MIN_RAM_GB: u32 = 16;
pub const DEFAULT_FOLDER_MB: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiskBusType {
    Nvme,
    Sata,
    Sas,
    Raid,
    Usb,
    Sd,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VolumeInfo {
    pub letter: String,
    pub fs: String,
    pub bus: DiskBusType,
    pub total_gb: u32,
    pub free_gb: u32,
    pub bitlocker_locked: bool,
}

/// Only Education, Enterprise (incl. LTSC), and IoT Enterprise support UWF (plan.md §13).
/// Pro and Pro Education return `false`.
pub fn supports_uwf(edition_id: &str, optional_feature_present: bool) -> bool {
    if !optional_feature_present {
        return false;
    }
    matches!(
        edition_id,
        "Education"
            | "EducationN"
            | "Enterprise"
            | "EnterpriseN"
            | "EnterpriseS"
            | "IoTEnterprise"
            | "IoTEnterpriseS"
    )
}

/// Filters internal NTFS volumes (`D:`, `E:`...) that must be explicitly decided by the teacher.
/// `C:` is always frozen; USB/SD/non-NTFS/locked BitLocker volumes are skipped silently.
pub fn promptable_extra_volumes(volumes: &[VolumeInfo]) -> Vec<String> {
    volumes
        .iter()
        .filter(|v| {
            !v.letter.eq_ignore_ascii_case("C:")
                && v.fs.eq_ignore_ascii_case("NTFS")
                && matches!(v.bus, DiskBusType::Nvme | DiskBusType::Sata | DiskBusType::Sas | DiskBusType::Raid)
                && !v.bitlocker_locked
        })
        .map(|v| v.letter.to_ascii_uppercase())
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FreezePlanStep {
    DecryptBitLockerIfPresent,
    DisableHibernationAndFastStartup,
    DisableVssAndDiskWritingTasks,
    DisablePagefileOnC,
    ShrinkVolumeForLabVeri { source_volume: String },
    MovePagefileToHiddenLabVeri { size_gb: u32 },
    CreateFixedVhdxForO { size_mb: u32 },
    ApplyNoExecuteAclToOAndProgramData,
    EnableUwfFeature,
    RebootFilterOff,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FreezePlanError {
    #[error("UWF bu Windows baskısında desteklenmiyor (Pro / Pro Education)")]
    UnsupportedEdition,
    #[error("{prefix} {0:?}", prefix = elab_proto::messages::UNDECIDED_VOLUMES_PREFIX)]
    UndecidedVolumes(Vec<String>),
    #[error("C: birimi açık bırakılamaz")]
    CannotExcludeC,
}

/// Generates the corrected `freeze setup` execution plan (plan.md §13 2026-12-16 fix):
/// unmovable files (`hiberfil.sys`, VSS, pagefile) are ALWAYS cleared BEFORE `Resize-Partition`.
pub fn build_freeze_setup_plan(
    edition_id: &str,
    uwf_feature_present: bool,
    ram_gb: u32,
    volumes: &[VolumeInfo],
    decisions: &BTreeMap<String, bool>,
    folder_size_mb: u32,
) -> Result<Vec<FreezePlanStep>, FreezePlanError> {
    if !supports_uwf(edition_id, uwf_feature_present) {
        return Err(FreezePlanError::UnsupportedEdition);
    }
    if decisions.iter().any(|(k, &v)| k.eq_ignore_ascii_case("C:") && !v) {
        return Err(FreezePlanError::CannotExcludeC);
    }
    let extras = promptable_extra_volumes(volumes);
    let missing: Vec<String> = extras
        .iter()
        .filter(|letter| !decisions.keys().any(|k| k.eq_ignore_ascii_case(letter)))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(FreezePlanError::UndecidedVolumes(missing));
    }

    let shrink_source = volumes
        .iter()
        .filter(|v| extras.iter().any(|e| e.eq_ignore_ascii_case(&v.letter)) && v.free_gb >= 10)
        .max_by_key(|v| v.free_gb)
        .map(|v| v.letter.to_ascii_uppercase())
        .unwrap_or_else(|| "C:".to_owned());

    let mut steps = vec![
        FreezePlanStep::DecryptBitLockerIfPresent,
        FreezePlanStep::DisableHibernationAndFastStartup,
        FreezePlanStep::DisableVssAndDiskWritingTasks,
    ];
    if ram_gb >= PAGEFILE_DISABLE_MIN_RAM_GB {
        steps.push(FreezePlanStep::DisablePagefileOnC);
    }
    steps.push(FreezePlanStep::ShrinkVolumeForLabVeri { source_volume: shrink_source });
    if ram_gb < PAGEFILE_DISABLE_MIN_RAM_GB {
        steps.push(FreezePlanStep::MovePagefileToHiddenLabVeri { size_gb: 3 });
    }
    steps.push(FreezePlanStep::CreateFixedVhdxForO {
        size_mb: if folder_size_mb == 0 { DEFAULT_FOLDER_MB } else { folder_size_mb },
    });
    steps.push(FreezePlanStep::ApplyNoExecuteAclToOAndProgramData);
    steps.push(FreezePlanStep::EnableUwfFeature);
    steps.push(FreezePlanStep::RebootFilterOff);
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_pro_and_pro_education_and_undecided_extra_volumes() {
        assert!(!supports_uwf("Professional", true));
        assert!(!supports_uwf("ProfessionalEducation", true));
        assert!(supports_uwf("Education", true));

        let vols = vec![
            VolumeInfo { letter: "C:".into(), fs: "NTFS".into(), bus: DiskBusType::Nvme, total_gb: 128, free_gb: 60, bitlocker_locked: false },
            VolumeInfo { letter: "D:".into(), fs: "NTFS".into(), bus: DiskBusType::Nvme, total_gb: 120, free_gb: 80, bitlocker_locked: false },
            VolumeInfo { letter: "E:".into(), fs: "NTFS".into(), bus: DiskBusType::Usb, total_gb: 32, free_gb: 20, bitlocker_locked: false },
        ];
        // USB E: is skipped, only D: must be decided
        assert_eq!(promptable_extra_volumes(&vols), vec!["D:"]);
        assert_eq!(
            build_freeze_setup_plan("Education", true, 16, &vols, &BTreeMap::new(), 1024),
            Err(FreezePlanError::UndecidedVolumes(vec!["D:".into()]))
        );
    }

    #[test]
    fn shrink_always_runs_after_hibernation_vss_and_pagefile_cleanup() {
        let vols = vec![
            VolumeInfo { letter: "C:".into(), fs: "NTFS".into(), bus: DiskBusType::Nvme, total_gb: 256, free_gb: 150, bitlocker_locked: false },
        ];
        let steps_16g = build_freeze_setup_plan("Education", true, 16, &vols, &BTreeMap::new(), 1024).unwrap();
        let idx_hiber = steps_16g.iter().position(|s| matches!(s, FreezePlanStep::DisableHibernationAndFastStartup)).unwrap();
        let idx_pf = steps_16g.iter().position(|s| matches!(s, FreezePlanStep::DisablePagefileOnC)).unwrap();
        let idx_shrink = steps_16g.iter().position(|s| matches!(s, FreezePlanStep::ShrinkVolumeForLabVeri { .. })).unwrap();
        assert!(idx_hiber < idx_shrink && idx_pf < idx_shrink);
        assert!(steps_16g.contains(&FreezePlanStep::ApplyNoExecuteAclToOAndProgramData));

        // 8 GB RAM must keep pagefile on hidden LabVeri instead of disabling it
        let steps_8g = build_freeze_setup_plan("Education", true, 8, &vols, &BTreeMap::new(), 1024).unwrap();
        assert!(!steps_8g.contains(&FreezePlanStep::DisablePagefileOnC));
        assert!(steps_8g.contains(&FreezePlanStep::MovePagefileToHiddenLabVeri { size_gb: 3 }));
    }
}
