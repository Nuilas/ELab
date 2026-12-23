// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows Filtering Platform: 4-tier weighted WAN-only block.

use super::*;

pub(super) fn add_wfp_v4_filter(
    engine: HANDLE,
    name: &str,
    weight: u8,
    permit: bool,
    cidr: Option<(u32, u32)>,
    remote_port: Option<u16>,
) -> Result<(), String> {
    unsafe {
        let mut wname = wide(name);
        let mut addr_mask = cidr.map(|(addr, mask)| FWP_V4_ADDR_AND_MASK { addr, mask });
        let mut conds: Vec<FWPM_FILTER_CONDITION0> = Vec::new();

        if let Some(ref mut am) = addr_mask {
            conds.push(FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                    r#type: FWP_V4_ADDR_MASK,
                    Anonymous: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0 {
                        v4AddrMask: am as *mut FWP_V4_ADDR_AND_MASK,
                    },
                },
            });
        }
        if let Some(port) = remote_port {
            conds.push(FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_IP_REMOTE_PORT,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                    r#type: FWP_UINT16,
                    Anonymous: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0 {
                        uint16: port,
                    },
                },
            });
        }

        let filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(wname.as_mut_ptr()),
                description: PWSTR::null(),
            },
            providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
            layerKey: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            subLayerKey: SUBLAYER_GUID,
            weight: FWP_VALUE0 {
                r#type: FWP_UINT8,
                Anonymous: FWP_VALUE0_0 { uint8: weight },
            },
            numFilterConditions: conds.len() as u32,
            filterCondition: if conds.is_empty() { std::ptr::null_mut() } else { conds.as_mut_ptr() },
            action: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                r#type: if permit { FWP_ACTION_PERMIT } else { FWP_ACTION_BLOCK },
                ..Default::default()
            },
            ..Default::default()
        };
        let mut id = 0u64;
        let rc = FwpmFilterAdd0(engine, &filter, None, Some(&mut id));
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("FwpmFilterAdd0 ({name}) hata: 0x{rc:08x}"))
        }
    }
}

pub(super) fn add_wfp_v6_loopback_permit(engine: HANDLE) -> Result<(), String> {
    unsafe {
        let mut wname = wide("ELab-W15-loopback-v6");
        let mut addr_mask = FWP_V6_ADDR_AND_MASK {
            addr: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            prefixLength: 128,
        };
        let cond = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                r#type: FWP_V6_ADDR_MASK,
                Anonymous: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0 {
                    v6AddrMask: &mut addr_mask,
                },
            },
        };
        let filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(wname.as_mut_ptr()),
                description: PWSTR::null(),
            },
            providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
            layerKey: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
            subLayerKey: SUBLAYER_GUID,
            weight: FWP_VALUE0 {
                r#type: FWP_UINT8,
                Anonymous: FWP_VALUE0_0 { uint8: 15 },
            },
            numFilterConditions: 1,
            filterCondition: &cond as *const _ as *mut _,
            action: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                r#type: FWP_ACTION_PERMIT,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut id = 0u64;
        let rc = FwpmFilterAdd0(engine, &filter, None, Some(&mut id));
        if rc == 0 { Ok(()) } else { Err(format!("FwpmFilterAdd0 v6 loopback hata: 0x{rc:08x}")) }
    }
}

pub(super) fn add_wfp_v6_block_all(engine: HANDLE) -> Result<(), String> {
    unsafe {
        let mut wname = wide("ELab-W1-wan-v6-block");
        let filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(wname.as_mut_ptr()),
                description: PWSTR::null(),
            },
            providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
            layerKey: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
            subLayerKey: SUBLAYER_GUID,
            weight: FWP_VALUE0 {
                r#type: FWP_UINT8,
                Anonymous: FWP_VALUE0_0 { uint8: 1 },
            },
            action: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                r#type: FWP_ACTION_BLOCK,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut id = 0u64;
        let rc = FwpmFilterAdd0(engine, &filter, None, Some(&mut id));
        if rc == 0 { Ok(()) } else { Err(format!("FwpmFilterAdd0 v6 hata: 0x{rc:08x}")) }
    }
}

pub fn apply_wfp_wan_block_win(teacher_ip: &str, proxy_addr: Option<&str>) -> Result<(), String> {
    let _ = remove_wfp_wan_block_win();
    unsafe {
        let mut engine = HANDLE::default();
        let rc = FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, None, &mut engine);
        if rc != 0 {
            return Err(format!("FwpmEngineOpen0 hata: 0x{rc:08x}"));
        }
        if FwpmTransactionBegin0(engine, 0) != 0 {
            let _ = FwpmEngineClose0(engine);
            return Err("FwpmTransactionBegin0 başarısız".into());
        }

        let mut p_name = wide("ELab WFP Provider");
        let provider = FWPM_PROVIDER0 {
            providerKey: PROVIDER_GUID,
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(p_name.as_mut_ptr()),
                description: PWSTR::null(),
            },
            ..Default::default()
        };
        let _ = FwpmProviderAdd0(engine, &provider, None);

        let mut s_name = wide("ELab WAN Block Sublayer");
        let sublayer = FWPM_SUBLAYER0 {
            subLayerKey: SUBLAYER_GUID,
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(s_name.as_mut_ptr()),
                description: PWSTR::null(),
            },
            providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
            weight: 0x8000,
            ..Default::default()
        };
        let _ = FwpmSubLayerAdd0(engine, &sublayer, None);

        let res: Result<(), String> = (|| {
            // Tier 1 (Weight 15): PERMIT loopback (IPv4 + IPv6 ::1) + Teacher PC
            add_wfp_v4_filter(engine, "ELab-W15-loopback", 15, true, parse_ipv4_cidr("127.0.0.0/8"), None)?;
            add_wfp_v6_loopback_permit(engine)?;
            if let Some(t_cidr) = parse_ipv4_cidr(teacher_ip) {
                add_wfp_v4_filter(engine, "ELab-W15-teacher", 15, true, Some(t_cidr), None)?;
            }

            // Tier 2 (Weight 12): BLOCK school proxy (overrides RFC1918 LAN permit!)
            // A proxy we cannot turn into an IPv4 rule must fail loudly: otherwise a LAN
            // proxy falls under the RFC1918 permit below and the block is silently bypassed.
            if let Some(proxy) = proxy_addr.filter(|p| !p.trim().is_empty()) {
                let p_cidr = parse_ipv4_cidr(proxy).ok_or_else(|| {
                    format!("proxy adresi IPv4 olmalı (ör. 10.0.0.5:8080), alınan: {proxy}")
                })?;
                let port = proxy
                    .rsplit_once(':')
                    .and_then(|(_, p)| p.trim().parse::<u16>().ok());
                add_wfp_v4_filter(engine, "ELab-W12-proxy-block", 12, false, Some(p_cidr), port)?;
            }

            // Tier 3 (Weight 8): PERMIT RFC1918 private LAN + link-local + multicast + broadcast
            for net in [
                "10.0.0.0/8",
                "172.16.0.0/12",
                "192.168.0.0/16",
                "169.254.0.0/16",
                "224.0.0.0/4",
                "255.255.255.255/32",
            ] {
                add_wfp_v4_filter(engine, &format!("ELab-W8-{net}"), 8, true, parse_ipv4_cidr(net), None)?;
            }

            // Tier 4 (Weight 1): BLOCK all remaining IPv4 + IPv6 WAN
            add_wfp_v4_filter(engine, "ELab-W1-wan-v4-block", 1, false, None, None)?;
            add_wfp_v6_block_all(engine)?;
            Ok(())
        })();

        if res.is_ok() {
            let commit_rc = FwpmTransactionCommit0(engine);
            let _ = FwpmEngineClose0(engine);
            if commit_rc == 0 {
                Ok(())
            } else {
                Err(format!("FwpmTransactionCommit0 hata: 0x{commit_rc:08x}"))
            }
        } else {
            let _ = FwpmTransactionAbort0(engine);
            let _ = FwpmEngineClose0(engine);
            res
        }
    }
}

pub fn remove_wfp_wan_block_win() -> Result<(), String> {
    const FWP_E_FILTER_NOT_FOUND: u32 = 0x8032_0003;
    const FWP_E_PROVIDER_NOT_FOUND: u32 = 0x8032_0005;
    const FWP_E_SUBLAYER_NOT_FOUND: u32 = 0x8032_0007;

    unsafe {
        let mut engine = HANDLE::default();
        let open_rc = FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, None, &mut engine);
        if open_rc != 0 {
            return Err(format!("FwpmEngineOpen0 hata: 0x{open_rc:08x}"));
        }
        let begin_rc = FwpmTransactionBegin0(engine, 0);
        if begin_rc != 0 {
            let _ = FwpmEngineClose0(engine);
            return Err(format!("FwpmTransactionBegin0 hata: 0x{begin_rc:08x}"));
        }

        let res: Result<(), String> = (|| {
            for layer in [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6] {
                // `actionMask: u32::MAX` is mandatory: Default::default() leaves it 0,
                // which matches zero PERMIT/BLOCK filters and leaves WAN permanently blocked.
                let tmpl = FWPM_FILTER_ENUM_TEMPLATE0 {
                    providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
                    layerKey: layer,
                    actionMask: u32::MAX,
                    ..Default::default()
                };
                let mut enum_h = HANDLE::default();
                let eh_rc = FwpmFilterCreateEnumHandle0(engine, Some(&tmpl), &mut enum_h);
                if eh_rc != 0 {
                    return Err(format!("FwpmFilterCreateEnumHandle0 hata: 0x{eh_rc:08x}"));
                }
                let mut enum_err: Option<String> = None;
                for _ in 0..64 {
                    let mut entries: *mut *mut FWPM_FILTER0 = std::ptr::null_mut();
                    let mut count = 0u32;
                    let er = FwpmFilterEnum0(engine, enum_h, 256, &mut entries, &mut count);
                    if er != 0 {
                        enum_err = Some(format!("FwpmFilterEnum0 hata: 0x{er:08x}"));
                        break;
                    }
                    if count == 0 || entries.is_null() {
                        break;
                    }
                    for i in 0..count as usize {
                        let f = *entries.add(i);
                        if !f.is_null() {
                            let del_rc = FwpmFilterDeleteById0(engine, (*f).filterId);
                            if del_rc != 0 && del_rc != FWP_E_FILTER_NOT_FOUND {
                                enum_err = Some(format!("FwpmFilterDeleteById0 hata: 0x{del_rc:08x}"));
                                break;
                            }
                        }
                    }
                    FwpmFreeMemory0(&mut (entries as *mut std::ffi::c_void));
                    if enum_err.is_some() {
                        break;
                    }
                }
                let _ = FwpmFilterDestroyEnumHandle0(engine, enum_h);
                if let Some(e) = enum_err {
                    return Err(e);
                }
            }

            let sub_rc = FwpmSubLayerDeleteByKey0(engine, &SUBLAYER_GUID);
            if sub_rc != 0 && sub_rc != FWP_E_SUBLAYER_NOT_FOUND {
                return Err(format!("FwpmSubLayerDeleteByKey0 hata: 0x{sub_rc:08x}"));
            }
            let prov_rc = FwpmProviderDeleteByKey0(engine, &PROVIDER_GUID);
            if prov_rc != 0 && prov_rc != FWP_E_PROVIDER_NOT_FOUND {
                return Err(format!("FwpmProviderDeleteByKey0 hata: 0x{prov_rc:08x}"));
            }
            Ok(())
        })();

        if res.is_ok() {
            let commit_rc = FwpmTransactionCommit0(engine);
            let _ = FwpmEngineClose0(engine);
            if commit_rc == 0 {
                Ok(())
            } else {
                Err(format!("FwpmTransactionCommit0 hata: 0x{commit_rc:08x}"))
            }
        } else {
            let _ = FwpmTransactionAbort0(engine);
            let _ = FwpmEngineClose0(engine);
            res
        }
    }
}

pub fn is_wfp_sublayer_present_win() -> bool {
    unsafe {
        let mut engine = HANDLE::default();
        if FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, None, &mut engine) != 0 {
            return false;
        }
        let mut sub: *mut FWPM_SUBLAYER0 = std::ptr::null_mut();
        let found = FwpmSubLayerGetByKey0(engine, &SUBLAYER_GUID, &mut sub) == 0 && !sub.is_null();
        if !sub.is_null() {
            FwpmFreeMemory0(&mut (sub as *mut std::ffi::c_void));
        }
        let _ = FwpmEngineClose0(engine);
        found
    }
}
