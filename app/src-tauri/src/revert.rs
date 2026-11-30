//! 백업으로 되돌리기 준비: 탈리마다 쓸 와이파이 비밀번호와 지금 주소를 정한다.
//!
//! - **비밀번호(인증)**: 탈리마다 **그 탈리의 원래 와이파이 이름**과 같은 장소 프로필에서 가져온다.
//!   서로 다른 와이파이에서 온 탈리를 한 번에 되돌려도 각자 맞는 비밀번호를 쓴다. 같은 와이파이
//!   이름의 프로필이 여럿인데 비밀번호가 서로 다르면 어느 것인지 알 수 없으므로 되돌리기를 시작하지
//!   않는다(보내기 전에 막는다). 맞는 프로필이 없으면 백업에 저장된 비밀번호를 쓰고, 그것도 없으면
//!   미리보기의 검사에서 막힌다.
//! - **지금 주소**: 고정 IP로 옮긴 탈리는 그 주소로 간다. DHCP로 옮긴 탈리는 주소를 알 수 없으므로
//!   지금 이 PC에 접속한 탈리 중 같은 번호인 것의 주소를 제안하고, 사용자가 확인하거나 입력한 값을
//!   쓴다.

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;

use serde::Serialize;
use tallybridge_tally_config::{BackupRecord, PlanKind, WifiAuth};

use crate::sites::SiteView;

/// 되돌릴 탈리 한 대(화면용).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RevertTarget {
    /// 백업 항목 번호.
    pub index: usize,
    /// 탈리 번호.
    pub tally_no: u16,
    /// 원래 와이파이 이름.
    pub original_ssid: String,
    /// 비밀번호를 가져올 장소 프로필 이름(없으면 백업에 저장된 값을 쓴다).
    pub password_from: Option<String>,
    /// 비밀번호를 지금 탈리에서 읽은 값으로 쓰는지(이 PC로 연결·밝기·번호를 되돌릴 때: 와이파이를 바꾼 적이 없다).
    pub password_from_tally: bool,
    /// 고정 IP로 옮겼으면 그 주소(그리로 간다).
    pub moved_ip: Option<Ipv4Addr>,
    /// DHCP로 옮긴 탈리: 이 PC에 접속한 같은 번호 탈리의 주소(하나일 때만).
    pub suggested_ip: Option<Ipv4Addr>,
    /// 사용자가 지금 주소를 확인·입력해야 하는지(DHCP로 옮긴 탈리).
    pub needs_address: bool,
}

/// 백업에서 되돌릴 탈리 목록을 만든다. `connected`는 이 PC에 접속한 탈리(주소, 번호)다.
pub fn targets(
    record: &BackupRecord,
    sites: &[SiteView],
    connected: &[(Ipv4Addr, Option<u8>)],
) -> Vec<RevertTarget> {
    // 이 PC로 연결과 기기 설정(밝기·번호) 백업은 와이파이를 바꾼 적이 없다: 비밀번호는 탈리에서 읽는다.
    let device_edit = record.kind == PlanKind::DeviceEdit;
    let relink = record.kind == PlanKind::Relink || device_edit;
    record
        .possibly_applied()
        .into_iter()
        .filter_map(|index| record.entries.get(index).map(|entry| (index, entry)))
        .map(|(index, entry)| {
            // 기기 설정 백업은 번호를 바꿨을 수 있다. 지금 그 탈리는 바꾼 뒤 번호다.
            let tally_no = if device_edit {
                entry.applied.tally_no
            } else {
                entry.original.tally_no
            };
            // 기기 설정은 주소를 바꾸지 않는다. 고정 IP 탈리는 그때 보낸 주소로 되돌린다(앱이 그 주소를 넣는다).
            // DHCP 탈리는 주소가 바뀌었을 수 있어 지금 주소를 확인받는다(아래 제안은 같은 번호가 하나뿐일 때만).
            let moved_ip = if device_edit {
                entry.applied.static_ip.then_some(entry.address)
            } else {
                entry.applied.static_ip.then_some(entry.applied.tally_ip)
            };
            let matches: Vec<Ipv4Addr> = connected
                .iter()
                .filter(|(_, no)| no.map(u16::from) == Some(tally_no))
                .map(|(ip, _)| *ip)
                .collect();
            let names: Vec<&str> = sites
                .iter()
                .filter(|site| site.wifi_ssid == entry.original.wifi_ssid)
                .map(|site| site.name.as_str())
                .collect();
            RevertTarget {
                index,
                tally_no,
                original_ssid: entry.original.wifi_ssid.clone(),
                password_from: (!relink && !names.is_empty()).then(|| names.join(", ")),
                password_from_tally: relink,
                moved_ip,
                suggested_ip: if moved_ip.is_none() && matches.len() == 1 {
                    matches.first().copied()
                } else {
                    None
                },
                needs_address: moved_ip.is_none(),
            }
        })
        .collect()
}

/// 탈리마다 쓸 와이파이 인증을 정한다.
///
/// `auth_of_ssid`는 와이파이 이름 → 그 이름의 장소 프로필들의 (이름, 인증)이다. 프로필이 여럿이고
/// 인증이 서로 다르면 오류다(어느 것으로 되돌릴지 알 수 없다).
pub fn entry_auth(
    record: &BackupRecord,
    indices: &[usize],
    auth_of_ssid: &HashMap<String, Vec<(String, WifiAuth)>>,
) -> Result<BTreeMap<usize, WifiAuth>, String> {
    let mut out = BTreeMap::new();
    for &index in indices {
        let Some(entry) = record.entries.get(index) else {
            continue;
        };
        let ssid = &entry.original.wifi_ssid;
        let Some(candidates) = auth_of_ssid.get(ssid).filter(|list| !list.is_empty()) else {
            continue;
        };
        let first = &candidates[0].1;
        if candidates.iter().any(|(_, auth)| auth != first) {
            let names: Vec<&str> = candidates.iter().map(|(name, _)| name.as_str()).collect();
            return Err(format!(
                "{}번 탈리의 원래 와이파이 '{ssid}'를 쓰는 장소 프로필이 여러 개({})이고 비밀번호가 서로 달라, 어느 비밀번호로 되돌릴지 정할 수 없습니다. 프로필을 하나만 남기거나 비밀번호를 맞춘 뒤 다시 하세요. 아무것도 보내지 않았습니다.",
                entry.original.tally_no,
                names.join(", ")
            ));
        }
        out.insert(index, first.clone());
    }
    Ok(out)
}

/// 화면에서 받은 지금 주소(항목 번호 → 글자)를 확인한다. DHCP로 옮긴 탈리는 반드시 있어야 한다.
pub fn address_overrides(
    record: &BackupRecord,
    indices: &[usize],
    given: &BTreeMap<usize, String>,
) -> Result<BTreeMap<usize, Ipv4Addr>, String> {
    let mut out = BTreeMap::new();
    for (&index, text) in given {
        let entry = record
            .entries
            .get(index)
            .filter(|_| indices.contains(&index))
            .ok_or_else(|| format!("되돌릴 목록에 없는 항목({index})의 주소를 받았습니다."))?;
        let ip = tallybridge_tally_config::parse_ipv4_strict(text.trim()).map_err(|violation| {
            format!(
                "{}번 탈리의 지금 주소: {}",
                entry.original.tally_no, violation.message
            )
        })?;
        out.insert(index, ip);
    }
    for &index in indices {
        if let Some(entry) = record.entries.get(index) {
            if !entry.applied.static_ip && !out.contains_key(&index) {
                return Err(format!(
                    "{}번 탈리는 공유기가 주소를 정하는 방식(DHCP)으로 옮겨서 지금 주소를 알아야 합니다. 주소를 입력하세요.",
                    entry.original.tally_no
                ));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tallybridge_tally_config::{BackupEntry, BackupResult, PlanKind, Secret, TallySettings};

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn settings(no: u16, ssid: &str, static_ip: bool, addr: &str) -> TallySettings {
        TallySettings {
            tally_name: format!("tally-{no}"),
            tally_no: no,
            mode_led1: 1,
            mode_led2: 2,
            led_brightness: 100,
            neopixel_amount: 8,
            neopixel_status: 1,
            neopixel_brightness: 50,
            wifi_ssid: ssid.to_string(),
            wifi_password: None,
            static_ip,
            tally_ip: ip(addr),
            subnet_mask: ip("255.255.255.0"),
            gateway: ip("192.168.0.1"),
            relay_ip: ip("192.168.0.10"),
        }
    }

    fn record(entries: Vec<(TallySettings, TallySettings)>) -> BackupRecord {
        BackupRecord {
            format: "tallybridge.backup".into(),
            version: 1,
            id: "b1".into(),
            revision: 1,
            created_unix_ms: 1,
            kind: PlanKind::Move,
            label: "렉케이스".into(),
            entries: entries
                .into_iter()
                .map(|(original, applied)| BackupEntry {
                    address: original.tally_ip,
                    original,
                    applied,
                    result: BackupResult::Accepted {
                        evidence: tallybridge_tally_config::AcceptEvidence::SavedMessage,
                    },
                })
                .collect(),
        }
    }

    fn two_ssids() -> BackupRecord {
        record(vec![
            (
                settings(1, "VisionHall-AP", true, "192.168.0.51"),
                settings(1, "RackCase-AP", true, "192.168.50.51"),
            ),
            (
                settings(2, "Lobby-AP", true, "192.168.0.52"),
                settings(2, "RackCase-AP", false, "0.0.0.0"),
            ),
        ])
    }

    fn password(text: &str) -> WifiAuth {
        WifiAuth::Password(Secret::new(text))
    }

    #[test]
    fn each_tally_gets_the_password_of_its_own_original_wifi() {
        let record = two_ssids();
        let auth = HashMap::from([
            (
                "VisionHall-AP".to_string(),
                vec![("비전홀".to_string(), password("vision-pass"))],
            ),
            (
                "Lobby-AP".to_string(),
                vec![("로비".to_string(), password("lobby-pass"))],
            ),
        ]);
        let chosen = entry_auth(&record, &[0, 1], &auth).unwrap();
        assert_eq!(chosen[&0], password("vision-pass"));
        assert_eq!(chosen[&1], password("lobby-pass"));

        // 같은 와이파이 이름의 프로필이 둘이고 비밀번호가 같으면 괜찮다.
        let same = HashMap::from([(
            "VisionHall-AP".to_string(),
            vec![
                ("비전홀".to_string(), password("vision-pass")),
                ("비전홀 2".to_string(), password("vision-pass")),
            ],
        )]);
        let chosen = entry_auth(&record, &[0, 1], &same).unwrap();
        assert_eq!(
            chosen.len(),
            1,
            "로비 탈리는 맞는 프로필이 없어 백업 값을 쓴다"
        );

        // 비밀번호가 다르면 정할 수 없다: 보내기 전에 막는다.
        let ambiguous = HashMap::from([(
            "VisionHall-AP".to_string(),
            vec![
                ("비전홀".to_string(), password("vision-pass")),
                ("비전홀 옛날".to_string(), password("old-pass")),
            ],
        )]);
        let error = entry_auth(&record, &[0, 1], &ambiguous).unwrap_err();
        assert!(error.contains("비전홀, 비전홀 옛날"), "{error}");
        assert!(error.contains("아무것도 보내지 않았습니다"));
    }

    #[test]
    fn dhcp_moved_tally_address_is_suggested_from_connected_tallies() {
        let record = two_ssids();
        let connected = vec![
            (ip("192.168.50.101"), Some(2)),
            (ip("192.168.50.51"), Some(1)),
        ];
        let rows = targets(&record, &[], &connected);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].moved_ip, Some(ip("192.168.50.51")));
        assert!(!rows[0].needs_address);
        assert_eq!(rows[0].suggested_ip, None);
        assert!(rows[1].needs_address);
        assert_eq!(rows[1].suggested_ip, Some(ip("192.168.50.101")));
        assert_eq!(rows[1].original_ssid, "Lobby-AP");

        // 같은 번호가 둘이면 제안하지 않는다(사용자가 입력).
        let twice = vec![
            (ip("192.168.50.101"), Some(2)),
            (ip("192.168.50.102"), Some(2)),
        ];
        assert_eq!(targets(&record, &[], &twice)[1].suggested_ip, None);
    }

    #[test]
    fn device_edit_reverts_at_the_address_it_was_sent_to_with_the_tallys_own_password() {
        // 3번(DHCP)의 밝기를 바꾸고 번호를 4번으로 바꾼 기록. 주소는 바꾸지 않았다.
        let mut original = settings(3, "VisionHall-AP", false, "0.0.0.0");
        original.neopixel_brightness = 128;
        let mut applied = original.clone();
        applied.tally_no = 4;
        applied.neopixel_brightness = 64;
        let mut record = record(vec![(original, applied)]);
        record.kind = PlanKind::DeviceEdit;
        record.entries[0].address = ip("192.168.0.53");
        // DHCP: 주소가 바뀌었을 수 있으므로 지금 주소를 확인받는다. 바꾼 뒤 번호(4번)로 접속한 탈리가 하나면 제안한다.
        let rows = targets(&record, &[], &[(ip("192.168.0.77"), Some(4))]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tally_no, 4);
        assert_eq!(rows[0].moved_ip, None);
        assert!(rows[0].needs_address);
        assert_eq!(rows[0].suggested_ip, Some(ip("192.168.0.77")));
        // 같은 번호가 둘이면 모호하다: 제안하지 않는다(옛 주소를 쓰지 않는다).
        let twice = [(ip("192.168.0.53"), Some(4)), (ip("192.168.0.77"), Some(4))];
        assert_eq!(targets(&record, &[], &twice)[0].suggested_ip, None);
        // 고정 IP 탈리는 그때 보낸 주소로 간다(주소를 묻지 않는다).
        let mut fixed = record.clone();
        fixed.entries[0].applied.static_ip = true;
        let rows = targets(&fixed, &[], &[]);
        assert_eq!(rows[0].moved_ip, Some(ip("192.168.0.53")));
        assert!(!rows[0].needs_address);
        // 와이파이를 바꾼 적이 없으므로 비밀번호는 탈리에서 읽는다(프로필을 찾지 않는다).
        assert!(rows[0].password_from_tally);
        assert_eq!(rows[0].password_from, None);
    }

    #[test]
    fn dhcp_moved_tally_needs_a_valid_current_address() {
        let record = two_ssids();
        let error = address_overrides(&record, &[0, 1], &BTreeMap::new()).unwrap_err();
        assert!(
            error.contains("2번 탈리") && error.contains("DHCP"),
            "{error}"
        );
        let bad = BTreeMap::from([(1, "192.168.50.1011".to_string())]);
        assert!(address_overrides(&record, &[0, 1], &bad)
            .unwrap_err()
            .contains("2번 탈리의 지금 주소"));
        let unknown = BTreeMap::from([(7, "192.168.50.101".to_string())]);
        assert!(address_overrides(&record, &[0, 1], &unknown).is_err());
        let good = BTreeMap::from([(1, " 192.168.50.101 ".to_string())]);
        let parsed = address_overrides(&record, &[0, 1], &good).unwrap();
        assert_eq!(parsed[&1], ip("192.168.50.101"));
    }
}
