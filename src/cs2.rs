//! CS2 Game Coordinator features.
//!
//! Rust port of `CsGcSession.cs`, `CsSoCacheParser.cs`, `CsLoadoutService.cs`,
//! `CsPremierScoreService.cs` plus the `CsLoadoutConstants` / `CsWeaponCatalog`
//! models they depend on.

use crate::cm::{CmError, GcWaiter, SteamCmClient, SteamGcClientMessage};
use crate::i18n::t;
use crate::models::{
    CsLoadoutApplyResult, CsLoadoutPreset, CsPremierScoreResult, CsRankingInfo,
};
use crate::util::{log_error, log_info, log_warn, SteamProtoReader, SteamProtoWriter};
use chrono::{DateTime, Utc};
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as TokioMutex;

// ===================== CsGcSession =====================

pub struct CsGcSession;

impl CsGcSession {
    pub const CS2_APP_ID: u32 = 730;
    pub const CLIENT_HELLO: u32 = 4006;
    pub const CLIENT_WELCOME: u32 = 4004;
    pub const CS_CLIENT_VERSION: u32 = 2_000_244;

    /// Enter the CS2 GC and wait for `ClientWelcome` (45 second overall budget).
    pub async fn connect(cm: &SteamCmClient) -> anyhow::Result<Vec<u8>> {
        Self::request_welcome(cm, Duration::from_secs(45)).await
    }

    /// Repeatedly send `ClientHello` and wait up to 4 seconds for `ClientWelcome`
    /// until the overall `timeout` expires.
    pub async fn request_welcome(
        cm: &SteamCmClient,
        timeout: Duration,
    ) -> anyhow::Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            let waiter = cm.begin_gc_wait(Self::CS2_APP_ID, Self::CLIENT_WELCOME, false)?;
            cm.send_gc_protobuf_message(
                Self::CS2_APP_ID,
                Self::CLIENT_HELLO,
                &Self::encode_client_hello(),
            )
            .await?;

            match waiter.wait(Duration::from_secs(4)).await {
                Ok(message) => return Ok(message.payload),
                Err(e) if e.is_timeout() => {}
                Err(e) => return Err(e.into()),
            }
        }

        Err(CmError::timeout_with(t("Cs_Gc_ConnectTimeout")).into())
    }

    pub fn encode_client_hello() -> Vec<u8> {
        let mut writer = SteamProtoWriter::new();
        writer.write_uint32(1, Self::CS_CLIENT_VERSION);
        writer.write_uint32(3, 0);
        writer.write_uint32(4, 0);
        writer.write_uint32(9, 0);
        writer.into_bytes()
    }

    pub fn get_account_id(steam_id64: u64) -> u32 {
        (steam_id64 & 0xFFFF_FFFF) as u32
    }
}

// ===================== CsLoadoutConstants =====================

pub struct CsLoadoutConstants;

impl CsLoadoutConstants {
    pub const ADJUST_EQUIP_SLOTS_MANUAL: u32 = 2531;

    pub const SO_CREATE: u32 = 21;
    pub const SO_UPDATE: u32 = 22;
    pub const SO_DESTROY: u32 = 23;
    pub const SO_CACHE_SUBSCRIBED: u32 = 24;
    pub const SO_UPDATE_MULTIPLE: u32 = 26;
    pub const SO_CACHE_SUBSCRIPTION_REFRESH: u32 = 28;
    pub const SO_TYPE_EQUIP_SLOT: i32 = 3;
    pub const SO_TYPE_DEFAULT_EQUIPPED_DEFINITION: i32 = 43;
    pub const SO_OWNER_TYPE_INDIVIDUAL: u32 = 1;

    pub const TEAM_TERRORIST: u32 = 2;
    pub const TEAM_COUNTER_TERRORIST: u32 = 3;

    pub const ITEM_ID_DEFAULT_ITEM_MASK: u64 = 0xF000_0000_0000_0000;
    pub const ITEM_DEFINITION_REVOLVER: u32 = 64;
    pub const ITEM_DEFINITION_DEAGLE: u32 = 1;

    pub const SECONDARY_SLOT_DEAGLE_DEFAULT: u32 = 6;
    pub const SECONDARY_SLOTS: [u32; 5] = [3, 4, 5, 6, 7];

    pub fn build_default_base_item_id(item_definition: u32) -> u64 {
        Self::ITEM_ID_DEFAULT_ITEM_MASK | item_definition as u64
    }

    /// In-game default weapon itemdef for each (team, slot).
    pub fn try_get_implicit_default(team: u32, slot: u32) -> Option<u32> {
        let value = match (team, slot) {
            // T: secondary0-4 / smg0-4 / rifle0-4
            (2, 2) => 4,
            (2, 3) => 2,
            (2, 4) => 36,
            (2, 5) => 30,
            (2, 6) => 1,
            (2, 8) => 35,
            (2, 9) => 25,
            (2, 10) => 23,
            (2, 11) => 19,
            (2, 12) => 17,
            (2, 14) => 13,
            (2, 15) => 7,
            (2, 16) => 40,
            (2, 17) => 39,
            (2, 18) => 9,
            // CT
            (3, 2) => 32,
            (3, 3) => 2,
            (3, 4) => 36,
            (3, 5) => 3,
            (3, 6) => 1,
            (3, 8) => 35,
            (3, 9) => 25,
            (3, 10) => 23,
            (3, 11) => 19,
            (3, 12) => 34,
            (3, 14) => 10,
            (3, 15) => 60,
            (3, 16) => 40,
            (3, 17) => 8,
            (3, 18) => 9,
            _ => return None,
        };
        Some(value)
    }
}

// ===================== CsWeaponCatalog =====================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CsWeaponCategory {
    Pistol,
    Mid,
    Rifle,
    Taser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CsLoadoutGroup {
    StarterPistol,
    OtherPistol,
    Mid,
    Rifle,
    Zeus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsWeapon {
    pub def: u32,
    pub class_name: &'static str,
    pub display_name: &'static str,
    pub category: CsWeaponCategory,
    pub t: bool,
    pub ct: bool,
    pub icon_file: &'static str,
    pub starter: bool,
}

impl CsWeapon {
    pub fn icon_uri(&self) -> String {
        format!("ms-appx:///Assets/weapons/{}.svg", self.icon_file)
    }

    /// Display name from i18n (`Weapon_<def>`); `display_name` is fallback/comment.
    pub fn localized_name(&self) -> String {
        t(&format!("Weapon_{}", self.def))
    }

    pub fn usable_by(&self, counter_terrorist: bool) -> bool {
        if counter_terrorist {
            self.ct
        } else {
            self.t
        }
    }
}

pub struct CsWeaponCatalog;

impl CsWeaponCatalog {
    pub const STARTER_PISTOL_SLOT: u32 = 2;
    pub const TASER_SLOT: u32 = 34;

    pub const OTHER_PISTOL_SLOTS: [u32; 4] = [3, 4, 5, 6];
    pub const PISTOL_SLOTS: [u32; 5] = [2, 3, 4, 5, 6];
    pub const MID_SLOTS: [u32; 5] = [8, 9, 10, 11, 12];
    pub const RIFLE_SLOTS: [u32; 5] = [14, 15, 16, 17, 18];

    pub const EDITOR_CATEGORIES: [CsWeaponCategory; 4] = [
        CsWeaponCategory::Pistol,
        CsWeaponCategory::Mid,
        CsWeaponCategory::Rifle,
        CsWeaponCategory::Taser,
    ];

    pub const EDITOR_GROUPS: [CsLoadoutGroup; 4] = [
        CsLoadoutGroup::StarterPistol,
        CsLoadoutGroup::OtherPistol,
        CsLoadoutGroup::Mid,
        CsLoadoutGroup::Rifle,
    ];

    pub const ALL: &'static [CsWeapon] = &[
        // ---- Pistols (slot 2-7) ----
        CsWeapon { def: 1, class_name: "weapon_deagle", display_name: "Desert Eagle", category: CsWeaponCategory::Pistol, t: true, ct: true, icon_file: "deagle", starter: false },
        CsWeapon { def: 2, class_name: "weapon_elite", display_name: "Dual Berettas", category: CsWeaponCategory::Pistol, t: true, ct: true, icon_file: "elite", starter: false },
        CsWeapon { def: 3, class_name: "weapon_fiveseven", display_name: "Five-SeveN", category: CsWeaponCategory::Pistol, t: false, ct: true, icon_file: "fiveseven", starter: false },
        CsWeapon { def: 4, class_name: "weapon_glock", display_name: "Glock-18", category: CsWeaponCategory::Pistol, t: true, ct: false, icon_file: "glock", starter: true },
        CsWeapon { def: 30, class_name: "weapon_tec9", display_name: "Tec-9", category: CsWeaponCategory::Pistol, t: true, ct: false, icon_file: "tec9", starter: false },
        CsWeapon { def: 32, class_name: "weapon_hkp2000", display_name: "P2000", category: CsWeaponCategory::Pistol, t: false, ct: true, icon_file: "hkp2000", starter: true },
        CsWeapon { def: 36, class_name: "weapon_p250", display_name: "P250", category: CsWeaponCategory::Pistol, t: true, ct: true, icon_file: "p250", starter: false },
        CsWeapon { def: 61, class_name: "weapon_usp_silencer", display_name: "USP-S", category: CsWeaponCategory::Pistol, t: false, ct: true, icon_file: "usp_silencer", starter: true },
        CsWeapon { def: 63, class_name: "weapon_cz75a", display_name: "CZ75-Auto", category: CsWeaponCategory::Pistol, t: true, ct: true, icon_file: "cz75a", starter: false },
        CsWeapon { def: 64, class_name: "weapon_revolver", display_name: "R8 Revolver", category: CsWeaponCategory::Pistol, t: true, ct: true, icon_file: "revolver", starter: false },
        // ---- Mid (SMG / shotgun / MG, slot 8-13) ----
        CsWeapon { def: 17, class_name: "weapon_mac10", display_name: "MAC-10", category: CsWeaponCategory::Mid, t: true, ct: false, icon_file: "mac10", starter: false },
        CsWeapon { def: 19, class_name: "weapon_p90", display_name: "P90", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "p90", starter: false },
        CsWeapon { def: 23, class_name: "weapon_mp5sd", display_name: "MP5-SD", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "mp5sd", starter: false },
        CsWeapon { def: 24, class_name: "weapon_ump45", display_name: "UMP-45", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "ump45", starter: false },
        CsWeapon { def: 25, class_name: "weapon_xm1014", display_name: "XM1014", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "xm1014", starter: false },
        CsWeapon { def: 26, class_name: "weapon_bizon", display_name: "PP-Bizon", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "bizon", starter: false },
        CsWeapon { def: 27, class_name: "weapon_mag7", display_name: "MAG-7", category: CsWeaponCategory::Mid, t: false, ct: true, icon_file: "mag7", starter: false },
        CsWeapon { def: 28, class_name: "weapon_negev", display_name: "Negev", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "negev", starter: false },
        CsWeapon { def: 29, class_name: "weapon_sawedoff", display_name: "Sawed-Off", category: CsWeaponCategory::Mid, t: true, ct: false, icon_file: "sawedoff", starter: false },
        CsWeapon { def: 33, class_name: "weapon_mp7", display_name: "MP7", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "mp7", starter: false },
        CsWeapon { def: 34, class_name: "weapon_mp9", display_name: "MP9", category: CsWeaponCategory::Mid, t: false, ct: true, icon_file: "mp9", starter: false },
        CsWeapon { def: 35, class_name: "weapon_nova", display_name: "Nova", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "nova", starter: false },
        CsWeapon { def: 14, class_name: "weapon_m249", display_name: "M249", category: CsWeaponCategory::Mid, t: true, ct: true, icon_file: "m249", starter: false },
        // ---- Rifles / snipers (slot 14-19) ----
        CsWeapon { def: 7, class_name: "weapon_ak47", display_name: "AK-47", category: CsWeaponCategory::Rifle, t: true, ct: false, icon_file: "ak47", starter: false },
        CsWeapon { def: 8, class_name: "weapon_aug", display_name: "AUG", category: CsWeaponCategory::Rifle, t: false, ct: true, icon_file: "aug", starter: false },
        CsWeapon { def: 9, class_name: "weapon_awp", display_name: "AWP", category: CsWeaponCategory::Rifle, t: true, ct: true, icon_file: "awp", starter: false },
        CsWeapon { def: 10, class_name: "weapon_famas", display_name: "FAMAS", category: CsWeaponCategory::Rifle, t: false, ct: true, icon_file: "famas", starter: false },
        CsWeapon { def: 11, class_name: "weapon_g3sg1", display_name: "G3SG1", category: CsWeaponCategory::Rifle, t: true, ct: false, icon_file: "g3sg1", starter: false },
        CsWeapon { def: 13, class_name: "weapon_galilar", display_name: "Galil AR", category: CsWeaponCategory::Rifle, t: true, ct: false, icon_file: "galilar", starter: false },
        CsWeapon { def: 16, class_name: "weapon_m4a1", display_name: "M4A4", category: CsWeaponCategory::Rifle, t: false, ct: true, icon_file: "m4a1", starter: false },
        CsWeapon { def: 38, class_name: "weapon_scar20", display_name: "SCAR-20", category: CsWeaponCategory::Rifle, t: false, ct: true, icon_file: "scar20", starter: false },
        CsWeapon { def: 39, class_name: "weapon_sg556", display_name: "SG 553", category: CsWeaponCategory::Rifle, t: true, ct: false, icon_file: "sg556", starter: false },
        CsWeapon { def: 40, class_name: "weapon_ssg08", display_name: "SSG 08", category: CsWeaponCategory::Rifle, t: true, ct: true, icon_file: "ssg08", starter: false },
        CsWeapon { def: 60, class_name: "weapon_m4a1_silencer", display_name: "M4A1-S", category: CsWeaponCategory::Rifle, t: false, ct: true, icon_file: "m4a1_silencer", starter: false },
    ];

    pub fn by_def(def: u32) -> Option<&'static CsWeapon> {
        Self::ALL.iter().find(|w| w.def == def)
    }

    pub fn slots_for(category: CsWeaponCategory) -> &'static [u32] {
        match category {
            CsWeaponCategory::Pistol => &Self::PISTOL_SLOTS,
            CsWeaponCategory::Mid => &Self::MID_SLOTS,
            CsWeaponCategory::Rifle => &Self::RIFLE_SLOTS,
            CsWeaponCategory::Taser => std::slice::from_ref(&Self::TASER_SLOT),
        }
    }

    pub fn category_for_slot(slot: u32) -> CsWeaponCategory {
        match slot {
            8..=12 => CsWeaponCategory::Mid,
            14..=18 => CsWeaponCategory::Rifle,
            34 => CsWeaponCategory::Taser,
            _ => CsWeaponCategory::Pistol,
        }
    }

    pub fn for_team_category(
        counter_terrorist: bool,
        category: CsWeaponCategory,
    ) -> Vec<&'static CsWeapon> {
        Self::ALL
            .iter()
            .filter(|w| w.category == category && w.usable_by(counter_terrorist))
            .collect()
    }

    pub fn group_of(weapon: &CsWeapon) -> CsLoadoutGroup {
        match weapon.category {
            CsWeaponCategory::Pistol => {
                if weapon.starter {
                    CsLoadoutGroup::StarterPistol
                } else {
                    CsLoadoutGroup::OtherPistol
                }
            }
            CsWeaponCategory::Mid => CsLoadoutGroup::Mid,
            CsWeaponCategory::Rifle => CsLoadoutGroup::Rifle,
            CsWeaponCategory::Taser => CsLoadoutGroup::Zeus,
        }
    }

    pub fn slots_for_group(group: CsLoadoutGroup) -> &'static [u32] {
        match group {
            CsLoadoutGroup::StarterPistol => std::slice::from_ref(&Self::STARTER_PISTOL_SLOT),
            CsLoadoutGroup::OtherPistol => &Self::OTHER_PISTOL_SLOTS,
            CsLoadoutGroup::Mid => &Self::MID_SLOTS,
            CsLoadoutGroup::Rifle => &Self::RIFLE_SLOTS,
            CsLoadoutGroup::Zeus => std::slice::from_ref(&Self::TASER_SLOT),
        }
    }

    pub fn group_for_slot(slot: u32) -> CsLoadoutGroup {
        match slot {
            2 => CsLoadoutGroup::StarterPistol,
            3..=6 => CsLoadoutGroup::OtherPistol,
            8..=12 => CsLoadoutGroup::Mid,
            14..=18 => CsLoadoutGroup::Rifle,
            34 => CsLoadoutGroup::Zeus,
            _ => CsLoadoutGroup::OtherPistol,
        }
    }

    pub fn group_name(group: CsLoadoutGroup) -> &'static str {
        match group {
            CsLoadoutGroup::StarterPistol => "Starting Pistol",
            CsLoadoutGroup::OtherPistol => "Other Pistols",
            CsLoadoutGroup::Mid => "Mid-Tier",
            CsLoadoutGroup::Rifle => "Rifles",
            CsLoadoutGroup::Zeus => "Zeus",
        }
    }

    pub fn for_team_group(
        counter_terrorist: bool,
        group: CsLoadoutGroup,
    ) -> Vec<&'static CsWeapon> {
        Self::ALL
            .iter()
            .filter(|w| Self::group_of(w) == group && w.usable_by(counter_terrorist))
            .collect()
    }
}

// ===================== CsSoCacheParser =====================

/// One loadout equip entry (team class, slot, itemdef). Shared by SO cache
/// parsing and loadout readback verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsLoadoutEntry {
    pub class_id: u32,
    pub slot_id: u32,
    pub item_definition: u32,
}

#[derive(Debug, Clone, Copy)]
struct EquipSlot {
    account_id: u32,
    class_id: u32,
    slot_id: u32,
    item_id: u64,
    item_definition: u32,
}

#[derive(Debug, Clone, Copy)]
struct DefaultEquippedDefinition {
    account_id: u32,
    item_definition: u32,
    class_id: u32,
    slot_id: u32,
}

pub struct CsSoCacheParser;

impl CsSoCacheParser {
    pub fn parse_loadout_from_welcome(
        welcome_payload: &[u8],
        account_id: u32,
    ) -> Result<Vec<CsLoadoutEntry>, String> {
        let mut entries = Vec::new();
        let mut reader = SteamProtoReader::new(welcome_payload);
        while let Some((field, wire_type)) = reader.try_read_tag()? {
            if field == 3 {
                let body = reader.read_length_delimited(wire_type)?;
                parse_so_cache_subscribed(&body, account_id, &mut entries)?;
            } else {
                reader.skip(wire_type)?;
            }
        }
        Ok(entries)
    }

    pub fn try_get_owner_soid_from_welcome(welcome_payload: &[u8]) -> Option<(u32, u64)> {
        let result = (|| -> Result<Option<(u32, u64)>, String> {
            let mut reader = SteamProtoReader::new(welcome_payload);
            while let Some((field, wire_type)) = reader.try_read_tag()? {
                if field != 3 {
                    reader.skip(wire_type)?;
                    continue;
                }
                let body = reader.read_length_delimited(wire_type)?;
                if let Some(found) = try_get_owner_soid_from_cache_subscribed(&body)? {
                    return Ok(Some(found));
                }
            }
            Ok(None)
        })();
        result.ok().flatten()
    }

    pub fn try_get_so_cache_version_from_welcome(welcome_payload: &[u8]) -> Option<u64> {
        let result = (|| -> Result<Option<u64>, String> {
            let mut reader = SteamProtoReader::new(welcome_payload);
            while let Some((field, wire_type)) = reader.try_read_tag()? {
                if field != 3 {
                    reader.skip(wire_type)?;
                    continue;
                }
                let body = reader.read_length_delimited(wire_type)?;
                if let Some(version) = try_get_so_cache_version_from_cache_subscribed(&body)? {
                    return Ok(Some(version));
                }
            }
            Ok(None)
        })();
        result.ok().flatten()
    }

    /// Merge one GC SO message into the loadout slot state. Upserts insert/update,
    /// destroys and `objects_removed` delete the key. Parse failures are ignored.
    pub fn apply_loadout_so_message(
        state: &mut HashMap<(u32, u32), u32>,
        msg_type: u32,
        payload: &[u8],
        account_id: u32,
    ) {
        let _ = (|| -> Result<(), String> {
            let mut upserts: Vec<CsLoadoutEntry> = Vec::new();
            let mut removals: Vec<(u32, u32)> = Vec::new();

            match msg_type {
                CsLoadoutConstants::SO_CACHE_SUBSCRIBED => {
                    parse_so_cache_subscribed(payload, account_id, &mut upserts)?;
                }
                CsLoadoutConstants::SO_UPDATE_MULTIPLE => {
                    parse_so_multiple_objects(payload, account_id, &mut upserts, &mut removals)?;
                }
                CsLoadoutConstants::SO_UPDATE | CsLoadoutConstants::SO_CREATE => {
                    try_add_loadout_entry_from_single_object(payload, account_id, &mut upserts)?;
                }
                CsLoadoutConstants::SO_DESTROY => {
                    parse_removal_from_single_object(payload, account_id, &mut removals)?;
                }
                _ => {}
            }

            for entry in upserts {
                state.insert((entry.class_id, entry.slot_id), entry.item_definition);
            }
            for key in removals {
                state.remove(&key);
            }
            Ok(())
        })();
    }

    pub fn is_loadout_so_message(msg_type: u32) -> bool {
        matches!(
            msg_type,
            CsLoadoutConstants::SO_CACHE_SUBSCRIBED
                | CsLoadoutConstants::SO_UPDATE_MULTIPLE
                | CsLoadoutConstants::SO_UPDATE
                | CsLoadoutConstants::SO_CREATE
                | CsLoadoutConstants::SO_DESTROY
        )
    }
}

fn try_get_owner_soid_from_cache_subscribed(body: &[u8]) -> Result<Option<(u32, u64)>, String> {
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field == 4 {
            let soid = reader.read_length_delimited(wire_type)?;
            return try_decode_owner_soid(&soid);
        }
        reader.skip(wire_type)?;
    }
    Ok(None)
}

fn try_get_so_cache_version_from_cache_subscribed(body: &[u8]) -> Result<Option<u64>, String> {
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field == 3 {
            let version = if wire_type == 1 {
                reader.read_fixed64(wire_type)?
            } else {
                reader.read_varint(wire_type)?
            };
            return Ok(Some(version));
        }
        reader.skip(wire_type)?;
    }
    Ok(None)
}

fn try_decode_owner_soid(body: &[u8]) -> Result<Option<(u32, u64)>, String> {
    let mut owner_type: u32 = 0;
    let mut owner_id: u64 = 0;
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => owner_type = reader.read_varint(wire_type)? as u32,
            2 => owner_id = reader.read_varint(wire_type)?,
            _ => reader.skip(wire_type)?,
        }
    }
    if owner_type != 0 && owner_id != 0 {
        Ok(Some((owner_type, owner_id)))
    } else {
        Ok(None)
    }
}

fn parse_so_multiple_objects(
    body: &[u8],
    account_id: u32,
    upserts: &mut Vec<CsLoadoutEntry>,
    removals: &mut Vec<(u32, u32)>,
) -> Result<(), String> {
    // CMsgSOMultipleObjects: objects_modified=2, objects_added=4,
    // objects_removed=5, version=3 (fixed64).
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if matches!(field, 2 | 4 | 5) && wire_type == 2 {
            let obj = reader.read_length_delimited(wire_type)?;
            if field == 5 {
                try_add_removal_from_object(&obj, account_id, removals, 1, 2)?;
            } else {
                try_add_loadout_entry_from_multiple_object(&obj, account_id, upserts)?;
            }
        } else {
            reader.skip(wire_type)?;
        }
    }
    Ok(())
}

fn parse_removal_from_single_object(
    body: &[u8],
    account_id: u32,
    removals: &mut Vec<(u32, u32)>,
) -> Result<(), String> {
    // CMsgSOSingleObject (SODestroy): type_id=2, object_data=3.
    try_add_removal_from_object(body, account_id, removals, 2, 3)
}

fn try_add_removal_from_object(
    body: &[u8],
    account_id: u32,
    removals: &mut Vec<(u32, u32)>,
    type_id_field: u32,
    object_data_field: u32,
) -> Result<(), String> {
    let mut type_id: i32 = 0;
    let mut object_data: Option<Vec<u8>> = None;
    let mut reader = SteamProtoReader::new(body);

    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field == type_id_field && wire_type == 0 {
            type_id = reader.read_varint(wire_type)? as u32 as i32;
        } else if field == object_data_field && wire_type == 2 {
            object_data = Some(reader.read_length_delimited(wire_type)?);
        } else {
            reader.skip(wire_type)?;
        }
    }

    let Some(object_data) = object_data else {
        return Ok(());
    };
    if object_data.is_empty() {
        return Ok(());
    }

    let (class_id, slot_id) = match type_id {
        CsLoadoutConstants::SO_TYPE_EQUIP_SLOT => {
            let Some(slot) = try_decode_equip_slot(&object_data)? else {
                return Ok(());
            };
            if slot.account_id != 0 && slot.account_id != account_id {
                return Ok(());
            }
            (slot.class_id, slot.slot_id)
        }
        CsLoadoutConstants::SO_TYPE_DEFAULT_EQUIPPED_DEFINITION => {
            let Some((acct, class_id, slot_id)) =
                try_decode_default_equipped_key(&object_data)?
            else {
                return Ok(());
            };
            if acct != 0 && acct != account_id {
                return Ok(());
            }
            (class_id, slot_id)
        }
        _ => return Ok(()),
    };

    if class_id != CsLoadoutConstants::TEAM_TERRORIST
        && class_id != CsLoadoutConstants::TEAM_COUNTER_TERRORIST
    {
        return Ok(());
    }
    removals.push((class_id, slot_id));
    Ok(())
}

fn try_decode_default_equipped_key(body: &[u8]) -> Result<Option<(u32, u32, u32)>, String> {
    let mut account_id: u32 = 0;
    let mut class_id: u32 = 0;
    let mut slot_id: u32 = 0;
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => account_id = reader.read_varint(wire_type)? as u32,
            3 => class_id = reader.read_varint(wire_type)? as u32,
            4 => slot_id = reader.read_varint(wire_type)? as u32,
            _ => reader.skip(wire_type)?,
        }
    }
    if class_id != 0 && slot_id != 0 {
        Ok(Some((account_id, class_id, slot_id)))
    } else {
        Ok(None)
    }
}

fn try_add_loadout_entry_from_multiple_object(
    body: &[u8],
    account_id: u32,
    entries: &mut Vec<CsLoadoutEntry>,
) -> Result<(), String> {
    let mut type_id: i32 = 0;
    let mut object_data: Option<Vec<u8>> = None;
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => type_id = reader.read_varint(wire_type)? as u32 as i32,
            2 => object_data = Some(reader.read_length_delimited(wire_type)?),
            _ => reader.skip(wire_type)?,
        }
    }
    try_append_decoded_entry(type_id, object_data.as_deref(), account_id, entries)
}

fn try_add_loadout_entry_from_single_object(
    body: &[u8],
    account_id: u32,
    entries: &mut Vec<CsLoadoutEntry>,
) -> Result<(), String> {
    let mut type_id: i32 = 0;
    let mut object_data: Option<Vec<u8>> = None;
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            2 => type_id = reader.read_varint(wire_type)? as u32 as i32,
            3 => object_data = Some(reader.read_length_delimited(wire_type)?),
            _ => reader.skip(wire_type)?,
        }
    }
    try_append_decoded_entry(type_id, object_data.as_deref(), account_id, entries)
}

fn try_append_decoded_entry(
    type_id: i32,
    object_data: Option<&[u8]>,
    account_id: u32,
    entries: &mut Vec<CsLoadoutEntry>,
) -> Result<(), String> {
    let Some(object_data) = object_data else {
        return Ok(());
    };
    if object_data.is_empty() {
        return Ok(());
    }

    if type_id == CsLoadoutConstants::SO_TYPE_EQUIP_SLOT {
        try_decode_equip_slot_entry(object_data, account_id, entries)?;
        return Ok(());
    }

    if type_id != CsLoadoutConstants::SO_TYPE_DEFAULT_EQUIPPED_DEFINITION {
        return Ok(());
    }
    let Some(entry) = try_decode_default_equipped_definition(object_data)? else {
        return Ok(());
    };
    if entry.account_id != account_id {
        return Ok(());
    }
    try_add_validated_entry(entries, entry.class_id, entry.slot_id, entry.item_definition);
    Ok(())
}

fn parse_so_cache_subscribed(
    body: &[u8],
    account_id: u32,
    entries: &mut Vec<CsLoadoutEntry>,
) -> Result<(), String> {
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field == 2 {
            let type_body = reader.read_length_delimited(wire_type)?;
            parse_subscribed_type(&type_body, account_id, entries)?;
        } else {
            reader.skip(wire_type)?;
        }
    }
    Ok(())
}

fn parse_subscribed_type(
    body: &[u8],
    account_id: u32,
    entries: &mut Vec<CsLoadoutEntry>,
) -> Result<(), String> {
    let mut type_id: i32 = 0;
    let mut object_data_list: Vec<Vec<u8>> = Vec::new();
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => type_id = reader.read_varint(wire_type)? as u32 as i32,
            2 => object_data_list.push(reader.read_length_delimited(wire_type)?),
            _ => reader.skip(wire_type)?,
        }
    }
    if type_id == 0 {
        return Ok(());
    }
    for object_data in &object_data_list {
        try_append_decoded_entry(type_id, Some(object_data), account_id, entries)?;
    }
    Ok(())
}

fn try_decode_equip_slot_entry(
    body: &[u8],
    account_id: u32,
    entries: &mut Vec<CsLoadoutEntry>,
) -> Result<bool, String> {
    let Some(slot) = try_decode_equip_slot(body)? else {
        return Ok(false);
    };
    if slot.account_id != 0 && slot.account_id != account_id {
        return Ok(false);
    }

    let mut item_definition = slot.item_definition;
    if item_definition == 0 {
        item_definition = match try_get_default_item_definition(slot.item_id) {
            Some(def) => def,
            None if slot.item_id > 0 && slot.item_id <= 10_000 => slot.item_id as u32,
            None => 0,
        };
    }
    Ok(try_add_validated_entry(
        entries,
        slot.class_id,
        slot.slot_id,
        item_definition,
    ))
}

fn try_get_default_item_definition(item_id: u64) -> Option<u32> {
    let mask = CsLoadoutConstants::ITEM_ID_DEFAULT_ITEM_MASK;
    if item_id & mask != mask {
        return None;
    }
    let item_definition = (item_id & !mask) as u32;
    if item_definition > 0 && item_definition <= 10_000 {
        Some(item_definition)
    } else {
        None
    }
}

fn try_decode_equip_slot(body: &[u8]) -> Result<Option<EquipSlot>, String> {
    let mut account_id: u32 = 0;
    let mut class_id: u32 = 0;
    let mut slot_id: u32 = 0;
    let mut item_id: u64 = 0;
    let mut item_definition: u32 = 0;
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => account_id = reader.read_varint(wire_type)? as u32,
            2 => class_id = reader.read_varint(wire_type)? as u32,
            3 => slot_id = reader.read_varint(wire_type)? as u32,
            4 => item_id = reader.read_varint(wire_type)?,
            5 => item_definition = reader.read_varint(wire_type)? as u32,
            _ => reader.skip(wire_type)?,
        }
    }
    if class_id == 0 || slot_id == 0 {
        return Ok(None);
    }
    Ok(Some(EquipSlot {
        account_id,
        class_id,
        slot_id,
        item_id,
        item_definition,
    }))
}

fn try_add_validated_entry(
    entries: &mut Vec<CsLoadoutEntry>,
    class_id: u32,
    slot_id: u32,
    item_definition: u32,
) -> bool {
    if class_id != CsLoadoutConstants::TEAM_TERRORIST
        && class_id != CsLoadoutConstants::TEAM_COUNTER_TERRORIST
    {
        return false;
    }
    // Accept all weapon loadout slots: 1=melee, 2-19=pistols/mid/rifles, 34=Zeus.
    if !(slot_id == 1 || (2..=19).contains(&slot_id) || slot_id == 34) {
        return false;
    }
    if item_definition == 0 || item_definition > 10_000 {
        return false;
    }
    entries.push(CsLoadoutEntry { class_id, slot_id, item_definition });
    true
}

fn try_decode_default_equipped_definition(
    body: &[u8],
) -> Result<Option<DefaultEquippedDefinition>, String> {
    let mut account_id: u32 = 0;
    let mut item_definition: u32 = 0;
    let mut class_id: u32 = 0;
    let mut slot_id: u32 = 0;
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => account_id = reader.read_varint(wire_type)? as u32,
            2 => item_definition = reader.read_varint(wire_type)? as u32,
            3 => class_id = reader.read_varint(wire_type)? as u32,
            4 => slot_id = reader.read_varint(wire_type)? as u32,
            _ => reader.skip(wire_type)?,
        }
    }
    if account_id == 0 || class_id == 0 || slot_id == 0 || item_definition == 0 {
        return Ok(None);
    }
    Ok(Some(DefaultEquippedDefinition {
        account_id,
        item_definition,
        class_id,
        slot_id,
    }))
}

// ===================== CsLoadoutService =====================

const EQUIP_SO_WAIT_TIMEOUT: Duration = Duration::from_secs(8);

static EQUIP_GATE: TokioMutex<()> = TokioMutex::const_new(());

pub struct CsLoadoutService;

impl CsLoadoutService {
    pub fn new() -> Self {
        Self
    }

    /// Apply a full loadout preset to both teams, verify by reading back the SO cache.
    /// Mirrors `CsLoadoutService.ApplyPresetAsync`.
    pub async fn apply_preset(
        &self,
        preset: &CsLoadoutPreset,
        refresh_token: &str,
        steam_id: &str,
    ) -> anyhow::Result<CsLoadoutApplyResult> {
        let _gate = EQUIP_GATE
            .try_lock()
            .map_err(|_| anyhow::anyhow!(t("Cs_Loadout_Busy")))?;
        self.apply_preset_core(preset, refresh_token, steam_id).await
    }

    /// Alias for [`apply_preset`](Self::apply_preset).
    pub async fn apply_preset_async(
        &self,
        preset: &CsLoadoutPreset,
        refresh_token: &str,
        steam_id: &str,
    ) -> anyhow::Result<CsLoadoutApplyResult> {
        self.apply_preset(preset, refresh_token, steam_id).await
    }

    async fn apply_preset_core(
        &self,
        preset: &CsLoadoutPreset,
        refresh_token: &str,
        steam_id: &str,
    ) -> anyhow::Result<CsLoadoutApplyResult> {
        match self
            .apply_preset_core_inner(preset, refresh_token, steam_id)
            .await
        {
            Ok(result) => Ok(result),
            Err(err) => {
                if let Some(conflict) = crate::cm::cm_conflict_of(&err) {
                    let message = if conflict == crate::cm::CmConflict::SessionReplaced {
                        err.to_string()
                    } else {
                        t("Cs_Loadout_CmDisconnected")
                    };
                    log_error(format!("一键配装失败：{}", message));
                    return Err(anyhow::anyhow!(message));
                }
                log_error(format!("一键配装失败：{}", err));
                Err(err)
            }
        }
    }

    async fn apply_preset_core_inner(
        &self,
        preset: &CsLoadoutPreset,
        refresh_token: &str,
        steam_id: &str,
    ) -> anyhow::Result<CsLoadoutApplyResult> {
        let steam_id64: u64 = steam_id
            .parse()
            .map_err(|_| anyhow::anyhow!(t("Cs_Loadout_BadSteam64")))?;
        let account_id = CsGcSession::get_account_id(steam_id64);

        let mut requested: Vec<(u32, u32, u32)> = Vec::new();
        for (&slot, &def) in &preset.t {
            requested.push((CsLoadoutConstants::TEAM_TERRORIST, slot, def));
        }
        for (&slot, &def) in &preset.ct {
            requested.push((CsLoadoutConstants::TEAM_COUNTER_TERRORIST, slot, def));
        }
        if requested.is_empty() {
            return Ok(CsLoadoutApplyResult { requested: 0, confirmed: 0, failures: Vec::new() });
        }

        // Precheck: only send entries that exist in the catalog, are usable by the team,
        // and whose group matches the slot. Invalid entries are recorded as failures.
        let mut failures: Vec<String> = Vec::new();
        let mut valid_requests: Vec<(u32, u32, u32)> = Vec::new();
        for &(team, slot, def) in &requested {
            let valid = match CsWeaponCatalog::by_def(def) {
                Some(weapon) => {
                    let counter_terrorist = team == CsLoadoutConstants::TEAM_COUNTER_TERRORIST;
                    weapon.usable_by(counter_terrorist)
                        && CsWeaponCatalog::slots_for_group(CsWeaponCatalog::group_of(weapon))
                            .contains(&slot)
                }
                None => false,
            };
            if valid {
                valid_requests.push((team, slot, def));
            } else {
                failures.push(describe_slot(team, slot, def));
            }
        }

        let cm = SteamCmClient::new();
        if let Err(e) = cm.connect_and_logon(refresh_token, steam_id).await {
            cm.dispose().await;
            return Err(e.into());
        }

        let inner_result: anyhow::Result<CsLoadoutApplyResult> = async {
            cm.set_games_played(&[CsGcSession::CS2_APP_ID]).await?;
            let welcome_payload = CsGcSession::connect(&cm).await?;

            let mut explicit_current: HashMap<(u32, u32), u32> = HashMap::new();
            for entry in CsSoCacheParser::parse_loadout_from_welcome(&welcome_payload, account_id)
                .map_err(|e| anyhow::anyhow!(e))?
            {
                explicit_current.insert((entry.class_id, entry.slot_id), entry.item_definition);
            }

            let mut to_send: Vec<(u32, u32, u32)> = Vec::new();
            for &(team, slot, def) in &valid_requests {
                if resolve_slot(&explicit_current, team, slot) != def {
                    to_send.push((team, slot, def));
                }
            }

            if to_send.is_empty() {
                log_info(format!(
                    "一键配装：{} 个位置已是目标状态，无需改动（非法条目 {} 个）。",
                    valid_requests.len(),
                    failures.len()
                ));
                return Ok(CsLoadoutApplyResult {
                    requested: requested.len(),
                    confirmed: valid_requests.len(),
                    failures,
                });
            }

            let tapped: Arc<StdMutex<Vec<SteamGcClientMessage>>> =
                Arc::new(StdMutex::new(Vec::new()));
            let tapped_for_tap = tapped.clone();
            cm.set_gc_message_tap(Some(Arc::new(move |message| {
                tapped_for_tap.lock().unwrap().push(message.clone());
            })));

            let mut final_explicit = explicit_current.clone();
            let equip_result: anyhow::Result<()> = async {
                let so_cache_version =
                    CsSoCacheParser::try_get_so_cache_version_from_welcome(&welcome_payload)
                        .unwrap_or(0);
                let change_num = build_change_num(so_cache_version);

                let slot_entries: Vec<(u32, u32, u64)> = to_send
                    .iter()
                    .map(|&(team, slot, def)| {
                        (team, slot, CsLoadoutConstants::build_default_base_item_id(def))
                    })
                    .collect();

                // Messages captured before sending (handshake trailing SO cache, etc.)
                // are baseline and must not count as a response to this 2531.
                let baseline_tap_count = tapped.lock().unwrap().len();

                cm.send_gc_protobuf_message(
                    CsGcSession::CS2_APP_ID,
                    CsLoadoutConstants::ADJUST_EQUIP_SLOTS_MANUAL,
                    &encode_adjust_equip_slots_multi(&slot_entries, change_num),
                )
                .await?;

                // GC replies to every 2531 with an ACK of the same type; SO updates
                // arrive in the same batch. Wait for either, then allow 1.2s for trailing
                // SO updates before merging.
                wait_for_equip_response(&cm, &tapped, baseline_tap_count).await?;
                tokio::time::sleep(Duration::from_millis(1200)).await;

                apply_tapped_loadout_messages(
                    &mut final_explicit,
                    &tapped,
                    baseline_tap_count,
                    account_id,
                );
                Ok(())
            }
            .await;
            cm.set_gc_message_tap(None);
            equip_result?;

            let all_satisfied = valid_requests
                .iter()
                .all(|&(team, slot, def)| resolve_slot(&final_explicit, team, slot) == def);

            // Still not all satisfied: request a fresh welcome and rebuild the explicit
            // map from the authoritative full SO cache (repeated hello resends it).
            if !all_satisfied {
                match CsGcSession::request_welcome(&cm, Duration::from_secs(15)).await {
                    Ok(fresh_welcome) => {
                        let mut fresh_explicit: HashMap<(u32, u32), u32> = HashMap::new();
                        for entry in
                            CsSoCacheParser::parse_loadout_from_welcome(&fresh_welcome, account_id)
                                .map_err(|e| anyhow::anyhow!(e))?
                        {
                            fresh_explicit
                                .insert((entry.class_id, entry.slot_id), entry.item_definition);
                        }
                        final_explicit = fresh_explicit;
                    }
                    Err(e) => {
                        if !crate::cm::is_timeout_error(&e) {
                            return Err(e);
                        }
                        // Fallback readback timeout: keep current verdict, don't block result.
                    }
                }
            }

            let mut confirmed = 0usize;
            let mut implicit_confirmed = 0usize;
            for &(team, slot, def) in &valid_requests {
                if resolve_slot(&final_explicit, team, slot) == def {
                    confirmed += 1;
                    if !final_explicit.contains_key(&(team, slot)) {
                        implicit_confirmed += 1;
                    }
                } else {
                    failures.push(describe_slot(team, slot, def));
                }
            }

            let result = CsLoadoutApplyResult {
                requested: requested.len(),
                confirmed,
                failures,
            };
            log_info(format!(
                "一键配装：请求 {}，确认 {}（其中已是内置默认 {} 个），失败 {}。",
                result.requested,
                result.confirmed,
                implicit_confirmed,
                result.failures.len()
            ));
            Ok(result)
        }
        .await;

        // Best-effort leave CS2 before logoff.
        let _ = cm.set_games_played(&[]).await;
        cm.dispose().await;
        inner_result
    }
}

impl Default for CsLoadoutService {
    fn default() -> Self {
        Self::new()
    }
}

async fn wait_for_equip_response(
    cm: &SteamCmClient,
    tapped: &Arc<StdMutex<Vec<SteamGcClientMessage>>>,
    start_index: usize,
) -> anyhow::Result<()> {
    let deadline = Instant::now() + EQUIP_SO_WAIT_TIMEOUT;
    let mut processed_count = start_index;
    let wait_types: [u32; 6] = [
        CsLoadoutConstants::ADJUST_EQUIP_SLOTS_MANUAL,
        CsLoadoutConstants::SO_UPDATE_MULTIPLE,
        CsLoadoutConstants::SO_CACHE_SUBSCRIBED,
        CsLoadoutConstants::SO_UPDATE,
        CsLoadoutConstants::SO_CREATE,
        CsLoadoutConstants::SO_DESTROY,
    ];

    while Instant::now() < deadline {
        let pending: Vec<SteamGcClientMessage> = {
            let messages = tapped.lock().unwrap();
            let pending = if processed_count < messages.len() {
                messages[processed_count..].to_vec()
            } else {
                Vec::new()
            };
            processed_count = messages.len();
            pending
        };

        if pending
            .iter()
            .any(|message| is_equip_response_message(message.message_type))
        {
            return Ok(());
        }

        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        let wait_slice = remaining.min(Duration::from_secs(1));

        for msg_type in wait_types {
            match cm
                .wait_for_gc_message(
                    CsGcSession::CS2_APP_ID,
                    msg_type,
                    wait_slice,
                    true,
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(e) if e.is_timeout() => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}

fn is_equip_response_message(msg_type: u32) -> bool {
    msg_type == CsLoadoutConstants::ADJUST_EQUIP_SLOTS_MANUAL
        || CsSoCacheParser::is_loadout_so_message(msg_type)
}

fn apply_tapped_loadout_messages(
    state: &mut HashMap<(u32, u32), u32>,
    tapped: &Arc<StdMutex<Vec<SteamGcClientMessage>>>,
    start_index: usize,
    account_id: u32,
) {
    let messages: Vec<SteamGcClientMessage> = {
        let guard = tapped.lock().unwrap();
        guard.iter().skip(start_index).cloned().collect()
    };
    for message in messages {
        if CsSoCacheParser::is_loadout_so_message(message.message_type) {
            CsSoCacheParser::apply_loadout_so_message(
                state,
                message.message_type,
                &message.payload,
                account_id,
            );
        }
    }
}

/// Real weapon of a slot: explicit SO entry if present, else the in-game default;
/// 0 if the slot is not in the default table.
fn resolve_slot(explicit_entries: &HashMap<(u32, u32), u32>, team: u32, slot: u32) -> u32 {
    if let Some(&def) = explicit_entries.get(&(team, slot)) {
        return def;
    }
    CsLoadoutConstants::try_get_implicit_default(team, slot).unwrap_or(0)
}

fn describe_slot(team: u32, slot: u32, def: u32) -> String {
    let team_name = if team == CsLoadoutConstants::TEAM_TERRORIST { "T" } else { "CT" };
    let name = CsWeaponCatalog::by_def(def)
        .map(|weapon| weapon.localized_name())
        .unwrap_or_else(|| def.to_string());
    format!("{} #{} {}", team_name, slot, name)
}

fn build_change_num(so_cache_version: u64) -> u32 {
    if so_cache_version != 0 {
        ((so_cache_version.wrapping_add(1)) & 0xFFFF_FFFF) as u32
    } else {
        1
    }
}

fn encode_adjust_equip_slots_multi(slots: &[(u32, u32, u64)], change_num: u32) -> Vec<u8> {
    let mut writer = SteamProtoWriter::new();
    for &(class_id, slot_id, item_id) in slots {
        let mut slot_writer = SteamProtoWriter::new();
        slot_writer.write_uint32(1, class_id);
        slot_writer.write_uint32(2, slot_id);
        slot_writer.write_uint64(3, item_id);
        writer.write_bytes(1, slot_writer.as_bytes());
    }
    writer.write_uint32(2, change_num);
    writer.into_bytes()
}

// ===================== CsPremierScoreService =====================

const CLIENT_REQUEST_PLAYERS_PROFILE: u32 = 9127;
const PLAYERS_PROFILE: u32 = 9128;
const MATCHMAKING_CLIENT2GC_HELLO: u32 = 9109;
const MATCHMAKING_GC2CLIENT_HELLO: u32 = 9110;
const PREMIER_RANK_TYPE_ID: u32 = 11;
/// Short wait for the legacy MatchmakingGC2ClientHello (9110). Current CS2 GC
/// builds never send it; cooldown now comes from Steam's GCPD page and VAC from
/// the public profile XML.
const HELLO_GRACE_WAIT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone)]
struct CsAccountProfile {
    account_id: u32,
    rankings: Vec<CsRankingInfo>,
    penalty_seconds: Option<u32>,
    penalty_reason: Option<u32>,
    vac_banned: Option<i32>,
    player_level: Option<i32>,
    in_match: bool,
}

pub struct CsPremierScoreService;

impl CsPremierScoreService {
    pub fn new() -> Self {
        Self
    }

    /// Query Premier score, rankings, cooldown/VAC/player level and China-license
    /// status. Mirrors `CsPremierScoreService.QueryAsync`.
    pub async fn query(
        &self,
        refresh_token: &str,
        steam_id: &str,
    ) -> anyhow::Result<CsPremierScoreResult> {
        let steam_id64: u64 = steam_id
            .parse()
            .map_err(|_| anyhow::anyhow!(t("Cs_Premier_BadSteam64")))?;
        let account_id = CsGcSession::get_account_id(steam_id64);

        let cm = SteamCmClient::new();
        if let Err(e) = cm.connect_and_logon(refresh_token, steam_id).await {
            cm.dispose().await;
            return Err(e.into());
        }

        let result: anyhow::Result<CsPremierScoreResult> = async {
            // Keep a cached waiter for the legacy MatchmakingGC2ClientHello (9110).
            // Since late 2026 the CS2 GC ignores 9109 and never sends 9110, so this
            // only catches it if an older GC build still pushes it.
            let hello_waiter = cm.begin_gc_wait(
                CsGcSession::CS2_APP_ID,
                MATCHMAKING_GC2CLIENT_HELLO,
                true,
            )?;

            let web_session =
                crate::cm::SteamWebSession::build(&cm, refresh_token, steam_id).await?;
            let cookie_header = web_session.cookie_header.clone();
            let cookie_for_china = cookie_header.clone();
            let cs2_is_china_task =
                tokio::spawn(async move { check_cs2_is_china(&cookie_for_china).await });
            // Cooldown comes from Steam's GCPD matchmaking page (authenticated).
            let steam_id_for_gcpd = steam_id.to_string();
            let gcpd_task = tokio::spawn(async move {
                fetch_gcpd_cooldown_seconds(&cookie_header, &steam_id_for_gcpd).await
            });
            // VAC status comes from the public Steam Community profile XML.
            let steam_id_owned = steam_id.to_string();
            let vac_task = tokio::spawn(async move { fetch_profile_xml_vac(&steam_id_owned).await });

            cm.set_games_played(&[CsGcSession::CS2_APP_ID]).await?;
            CsGcSession::connect(&cm).await?;

            // Harmless on current GC builds; kept for older ones.
            let _ = cm
                .send_gc_protobuf_message(
                    CsGcSession::CS2_APP_ID,
                    MATCHMAKING_CLIENT2GC_HELLO,
                    &[],
                )
                .await;

            let profile_waiter = cm.begin_gc_wait(
                CsGcSession::CS2_APP_ID,
                PLAYERS_PROFILE,
                false,
            )?;
            cm.send_gc_protobuf_message(
                CsGcSession::CS2_APP_ID,
                CLIENT_REQUEST_PLAYERS_PROFILE,
                &encode_players_profile_request(account_id),
            )
            .await?;

            let profile_message = profile_waiter.wait(Duration::from_secs(30)).await?;
            let profile = decode_players_profile(account_id, &profile_message.payload)?;

            let hello = match await_hello_waiter(hello_waiter, HELLO_GRACE_WAIT).await? {
                Some(data) => Some(data),
                None => wait_for_matchmaking_hello(&cm, Duration::from_millis(250)).await?,
            };

            log_info(format!(
                "CS2 profile decoded: level={:?} penalty_seconds={:?} penalty_reason={:?} vac_banned={:?} rankings={}.",
                profile.player_level,
                profile.penalty_seconds,
                profile.penalty_reason,
                profile.vac_banned,
                profile.rankings.len()
            ));

            let cs2_is_china = cs2_is_china_task.await.ok().flatten();
            let gcpd_seconds = gcpd_task.await.ok().flatten();
            let xml_vac = vac_task.await.ok().flatten();
            log_info(format!(
                "CS2 status sources: gcpd_cooldown_seconds={:?} profile_xml_vac={:?} cs2_is_china={:?}.",
                gcpd_seconds, xml_vac, cs2_is_china
            ));

            let penalty_seconds = gcpd_seconds
                .or_else(|| hello.as_ref().and_then(|h| h.penalty_seconds))
                .or(profile.penalty_seconds);
            let penalty_reason = if penalty_seconds.unwrap_or(0) > 0 {
                hello
                    .as_ref()
                    .and_then(|h| h.penalty_reason)
                    .or(profile.penalty_reason)
                    .filter(|r| *r != 0)
            } else {
                None
            };
            let vac_banned = xml_vac
                .or_else(|| hello.as_ref().and_then(|h| h.vac_banned))
                .or(profile.vac_banned);

            if penalty_seconds.is_none() {
                log_warn(
                    "CS2 cooldown unavailable: GCPD page and GC profile returned no cooldown data.",
                );
            }

            let premier = profile
                .rankings
                .iter()
                .find(|ranking| ranking.rank_type_id == PREMIER_RANK_TYPE_ID)
                .cloned();

            Ok(CsPremierScoreResult {
                steam_id: steam_id.to_string(),
                account_id,
                premier_ranking: premier,
                rankings: profile.rankings,
                penalty_seconds,
                penalty_reason,
                vac_banned,
                player_level: profile.player_level,
                in_match: profile.in_match,
                cs2_is_china,
            })
        }
        .await;

        let _ = cm.set_games_played(&[]).await;
        cm.dispose().await;
        result
    }

    /// Alias for [`query`](Self::query).
    pub async fn query_async(
        &self,
        refresh_token: &str,
        steam_id: &str,
    ) -> anyhow::Result<CsPremierScoreResult> {
        self.query(refresh_token, steam_id).await
    }
}

impl Default for CsPremierScoreService {
    fn default() -> Self {
        Self::new()
    }
}

/// Wait one round for 9110; a timeout yields `None` so the caller can decide to
/// reconnect the GC. 9110 and PlayersProfile account entries share the same proto.
async fn await_hello_waiter(
    waiter: GcWaiter,
    timeout: Duration,
) -> anyhow::Result<Option<CsAccountProfile>> {
    match waiter.wait(timeout).await {
        Ok(message) => {
            let profile = decode_account_profile(&message.payload)
                .map_err(|e| anyhow::anyhow!(e))?;
            Ok(Some(profile))
        }
        Err(e) if e.is_timeout() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

async fn wait_for_matchmaking_hello(
    cm: &SteamCmClient,
    timeout: Duration,
) -> anyhow::Result<Option<CsAccountProfile>> {
    let waiter = cm.begin_gc_wait(
        CsGcSession::CS2_APP_ID,
        MATCHMAKING_GC2CLIENT_HELLO,
        true,
    )?;
    await_hello_waiter(waiter, timeout).await
}

/// Whether this account's licenses contain the Steam China PW Grant.
/// `None` means it could not be determined.
async fn check_cs2_is_china(cookie_header: &str) -> Option<bool> {
    let client = licenses_http_client();
    let response = client
        .get("https://store.steampowered.com/account/licenses/?l=schinese")
        .header("Cookie", cookie_header)
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .await
        .ok()?;

    let status = response.status();
    if (300..400).contains(&status.as_u16()) {
        return None;
    }
    if !status.is_success() {
        return None;
    }

    let html = response.text().await.ok()?;
    has_steam_china_pw_grant(&html)
}

/// Reads the remaining competitive cooldown (in seconds) from Steam's GCPD
/// matchmaking page. `Some(0)` means no cooldown ("Never"), `None` means the
/// page could not be read or did not contain the cooldown table.
async fn fetch_gcpd_cooldown_seconds(cookie_header: &str, steam_id: &str) -> Option<u32> {
    // GCPD lives on steamcommunity.com and can redirect (canonical URL, login).
    // Follow redirects here and read the final page; the licensed page client keeps
    // redirects disabled on purpose.
    let client = community_http_client();
    // Force English so the cooldown table headers and "Never" are predictable.
    let cookie = format!("{}; Steam_Language=english", cookie_header);
    let url = format!(
        "https://steamcommunity.com/profiles/{}/gcpd/730/?tab=matchmaking&l=english",
        steam_id
    );
    let response = client
        .get(&url)
        .header("Cookie", cookie)
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .await
        .ok()?;
    let status = response.status();
    let final_url = response.url().to_string();
    if final_url.contains("/login/") {
        log_warn(
            "GCPD matchmaking page rejected the web session (redirected to login); cooldown unknown.",
        );
        return None;
    }
    if !status.is_success() {
        log_warn(format!(
            "GCPD matchmaking page unavailable (HTTP {}); cooldown unknown.",
            status.as_u16()
        ));
        return None;
    }
    let html = response.text().await.ok()?;
    let parsed = parse_gcpd_cooldown_seconds(&html, Utc::now());
    if parsed.is_none() {
        log_warn("GCPD matchmaking page did not contain a readable cooldown table.");
    }
    parsed
}

fn community_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::limited(5))
            .gzip(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn parse_gcpd_cooldown_seconds(html: &str, now: DateTime<Utc>) -> Option<u32> {
    let content = re_non_content().replace_all(html, "");
    let mut found_table = false;
    let mut saw_never = false;
    let mut max_remaining: Option<u32> = None;

    for table in re_table().captures_iter(&content) {
        let body = table.name("body").map(|m| m.as_str()).unwrap_or("");
        let rows: Vec<&str> = re_row()
            .captures_iter(body)
            .map(|cap| cap.name("body").map(|m| m.as_str()).unwrap_or(""))
            .collect();
        let Some((header_row, data_rows)) = rows.split_first() else {
            continue;
        };
        let header_cells = parse_cells(header_row);
        if header_cells.len() < 3 {
            continue;
        }
        let headers: Vec<String> = header_cells
            .iter()
            .map(|c| read_cell_text(c.body).to_lowercase())
            .collect();
        if !headers[0].contains("cooldown expiration") || !headers[1].contains("cooldown level") {
            continue;
        }
        found_table = true;
        for row in data_rows {
            let cells = parse_cells(row);
            let Some(first) = cells.first() else { continue };
            let value = read_cell_text(first.body);
            if value.is_empty() || value.eq_ignore_ascii_case("never") {
                saw_never = true;
                continue;
            }
            match parse_gcpd_gmt_time(&value) {
                Some(expiry) => {
                    let remaining = expiry.signed_duration_since(now).num_seconds();
                    if remaining <= 0 {
                        saw_never = true;
                    } else {
                        let secs = remaining.min(u32::MAX as i64) as u32;
                        max_remaining = Some(max_remaining.map_or(secs, |m| m.max(secs)));
                    }
                }
                None => {
                    log_warn(format!("GCPD cooldown value not recognized: {}", value));
                }
            }
        }
    }

    if !found_table {
        return None;
    }
    match max_remaining {
        Some(secs) => Some(secs),
        None if saw_never => Some(0),
        None => None,
    }
}

fn parse_gcpd_gmt_time(text: &str) -> Option<DateTime<Utc>> {
    let cleaned = text.replace("GMT", " ");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let datetime = format!("{} {}", parts[0], parts[1]);
    chrono::NaiveDateTime::parse_from_str(&datetime, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc))
}

fn read_cell_text(html: &str) -> String {
    let text = re_tag().replace_all(html, " ");
    let decoded = html_decode(&text);
    re_whitespace().replace_all(&decoded, " ").trim().to_string()
}

/// VAC flag from the public Steam Community profile XML (`0` clean, `1` banned).
async fn fetch_profile_xml_vac(steam_id: &str) -> Option<i32> {
    let url = format!("https://steamcommunity.com/profiles/{}/?xml=1", steam_id);
    let client = licenses_http_client();
    let response = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let xml = response.text().await.ok()?;
    parse_profile_xml_vac(&xml)
}

fn parse_profile_xml_vac(xml: &str) -> Option<i32> {
    let start = xml.find("<vacBanned>")? + "<vacBanned>".len();
    let end = xml[start..].find("</vacBanned>")? + start;
    xml[start..end].trim().parse::<i32>().ok()
}

fn licenses_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .gzip(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn encode_players_profile_request(account_id: u32) -> Vec<u8> {
    let mut writer = SteamProtoWriter::new();
    writer.write_uint32(3, account_id);
    writer.write_uint32(4, 32);
    writer.into_bytes()
}

fn decode_players_profile(
    requested_account_id: u32,
    body: &[u8],
) -> anyhow::Result<CsAccountProfile> {
    let mut profiles: Vec<CsAccountProfile> = Vec::new();
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader
        .try_read_tag()
        .map_err(|e| anyhow::anyhow!(e))?
    {
        match field {
            2 => {
                let profile_bytes = reader
                    .read_length_delimited(wire_type)
                    .map_err(|e| anyhow::anyhow!(e))?;
                profiles.push(
                    decode_account_profile(&profile_bytes).map_err(|e| anyhow::anyhow!(e))?,
                );
            }
            _ => reader.skip(wire_type).map_err(|e| anyhow::anyhow!(e))?,
        }
    }
    let profile = profiles
        .iter()
        .find(|profile| profile.account_id == requested_account_id)
        .cloned()
        .or_else(|| profiles.into_iter().next())
        .ok_or_else(|| anyhow::anyhow!(t("Cs_Premier_NoProfile")))?;
    Ok(profile)
}

fn decode_account_profile(body: &[u8]) -> Result<CsAccountProfile, String> {
    let mut account_id: u32 = 0;
    let mut penalty_seconds: Option<u32> = None;
    let mut penalty_reason: Option<u32> = None;
    let mut vac_banned: Option<i32> = None;
    let mut player_level: Option<i32> = None;
    let mut in_match = false;
    let mut rankings: Vec<CsRankingInfo> = Vec::new();

    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => account_id = reader.read_varint(wire_type)? as u32,
            2 => {
                in_match = true;
                reader.skip(wire_type)?;
            }
            4 => {
                // penalty_seconds is signed: expired cooldowns come back negative and
                // sign-extended to 64 bits. Read as int32; <= 0 becomes 0.
                let penalty = reader.read_varint(wire_type)? as u32 as i32;
                penalty_seconds = Some(if penalty > 0 { penalty as u32 } else { 0 });
            }
            5 => penalty_reason = Some(reader.read_varint(wire_type)? as u32),
            6 => vac_banned = Some(reader.read_varint(wire_type)? as u32 as i32),
            7 | 20 => {
                let ranking_bytes = reader.read_length_delimited(wire_type)?;
                rankings.push(decode_ranking(&ranking_bytes)?);
            }
            17 => player_level = Some(reader.read_varint(wire_type)? as u32 as i32),
            _ => reader.skip(wire_type)?,
        }
    }

    Ok(CsAccountProfile {
        account_id,
        rankings,
        penalty_seconds,
        penalty_reason,
        vac_banned,
        player_level,
        in_match,
    })
}

fn decode_ranking(body: &[u8]) -> Result<CsRankingInfo, String> {
    let mut rank_type_id: u32 = 0;
    let mut rank_id: u32 = 0;
    let mut wins: u32 = 0;
    let mut map_id: Option<u32> = None;

    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            2 => rank_id = reader.read_varint(wire_type)? as u32,
            3 => wins = reader.read_varint(wire_type)? as u32,
            6 => rank_type_id = reader.read_varint(wire_type)? as u32,
            13 => {
                let bytes = reader.read_length_delimited(wire_type)?;
                if map_id.is_none() {
                    map_id = decode_per_map_rank_map_id(&bytes)?;
                }
            }
            _ => reader.skip(wire_type)?,
        }
    }

    Ok(CsRankingInfo { rank_type_id, rank_id, wins, map_id })
}

fn decode_per_map_rank_map_id(body: &[u8]) -> Result<Option<u32>, String> {
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field == 1 {
            return Ok(Some(reader.read_varint(wire_type)? as u32));
        }
        reader.skip(wire_type)?;
    }
    Ok(None)
}

// ===================== Steam license page parser =====================

struct HtmlCell<'a> {
    tag: &'a str,
    attributes: &'a str,
    body: &'a str,
}

fn re_non_content() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)<!--.*?-->|<(?:script|style)\b(?:[^"'<>]|"[^"]*"|'[^']*')*>.*?</(?:script|style)\s*>"#,
        )
        .unwrap()
    })
}

fn re_table() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)<table\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>(?P<body>.*?)</table\s*>"#,
        )
        .unwrap()
    })
}

fn re_row() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)<tr\b(?:[^"'<>]|"[^"]*"|'[^']*')*>(?P<body>.*?)</tr\s*>"#,
        )
        .unwrap()
    })
}

fn re_open_row() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<tr\b(?:[^"'<>]|"[^"]*"|'[^']*')*>"#).unwrap()
    })
}

fn re_cell() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)<(?P<tag>td|th)\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>(?P<body>.*?)</(?:td|th)\s*>"#,
        )
        .unwrap()
    })
}

fn re_anchor() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<a\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>"#).unwrap()
    })
}

fn re_attribute() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)(?:^|\s)(?P<name>[^\s=/>]+)\s*=\s*(?:"(?P<double>[^"]*)"|'(?P<single>[^']*)'|(?P<unquoted>[^\s"'=<>`]+))"#,
        )
        .unwrap()
    })
}

fn re_div() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)<div\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>(?P<body>.*?)</div\s*>"#,
        )
        .unwrap()
    })
}

fn re_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<(?:[^"'<>]|"[^"]*"|'[^']*')*>"#).unwrap()
    })
}

fn re_whitespace() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\s+"#).unwrap())
}

/// Port of `SteamLicensePageParser.HasSteamChinaPwGrant`: identifies the PW Grant
/// only inside the license table's entry-name column. Login/error pages, broken
/// structure or an unparsed next page return `None` (unknown), never `false`.
pub fn has_steam_china_pw_grant(html: &str) -> Option<bool> {
    if html.trim().is_empty() {
        return None;
    }

    let content = re_non_content().replace_all(html, "");
    let mut recognized = false;
    let mut incomplete = false;

    for table in re_table().captures_iter(&content) {
        let attributes = table.name("attributes").map(|m| m.as_str()).unwrap_or("");
        if !has_class(attributes, "account_table") {
            continue;
        }

        let table_body = table.name("body").map(|m| m.as_str()).unwrap_or("");
        let rows: Vec<&str> = re_row()
            .captures_iter(table_body)
            .map(|cap| cap.name("body").map(|m| m.as_str()).unwrap_or(""))
            .collect();
        let has_license_header = rows
            .iter()
            .any(|row_body| is_license_header(&parse_cells(row_body)));
        if !has_license_header {
            continue;
        }

        recognized = true;
        incomplete |= re_open_row().find_iter(table_body).count() != rows.len();

        for row_body in rows {
            let cells = parse_cells(row_body);
            if is_license_header(&cells) {
                continue;
            }

            if cells.len() != 3
                || cells.iter().any(|cell| !cell.tag.eq_ignore_ascii_case("td"))
                || !has_class(cells[0].attributes, "license_date_col")
                || !has_class(cells[2].attributes, "license_acquisition_col")
            {
                incomplete = true;
                continue;
            }

            let name = read_license_name(cells[1].body);
            if name.is_empty() {
                incomplete = true;
            } else if name == "Steam China PW Grant" {
                return Some(true);
            }
        }
    }

    if !recognized || incomplete {
        return None;
    }

    for anchor in re_anchor().captures_iter(&content) {
        let attributes = anchor.name("attributes").map(|m| m.as_str()).unwrap_or("");
        if has_class(attributes, "license_paginator_next") {
            return None;
        }
    }

    Some(false)
}

fn parse_cells(html: &str) -> Vec<HtmlCell<'_>> {
    re_cell()
        .captures_iter(html)
        .map(|cap| HtmlCell {
            tag: cap.name("tag").map(|m| m.as_str()).unwrap_or(""),
            attributes: cap.name("attributes").map(|m| m.as_str()).unwrap_or(""),
            body: cap.name("body").map(|m| m.as_str()).unwrap_or(""),
        })
        .collect()
}

fn is_license_header(cells: &[HtmlCell<'_>]) -> bool {
    cells.len() == 3
        && cells
            .iter()
            .all(|cell| cell.tag.eq_ignore_ascii_case("th"))
        && has_class(cells[0].attributes, "license_date_col")
        && has_class(cells[2].attributes, "license_acquisition_col")
}

fn has_class(attributes: &str, expected: &str) -> bool {
    for cap in re_attribute().captures_iter(attributes) {
        let name = cap.name("name").map(|m| m.as_str()).unwrap_or("");
        if !name.eq_ignore_ascii_case("class") {
            continue;
        }
        let value = if let Some(m) = cap.name("double") {
            m.as_str()
        } else if let Some(m) = cap.name("single") {
            m.as_str()
        } else {
            cap.name("unquoted").map(|m| m.as_str()).unwrap_or("")
        };
        let decoded = html_decode(value);
        return decoded.split_whitespace().any(|part| part == expected);
    }
    false
}

fn read_license_name(html: &str) -> String {
    let without_controls = re_div().replace_all(html, |caps: &regex::Captures<'_>| {
        let attributes = caps.name("attributes").map(|m| m.as_str()).unwrap_or("");
        if has_class(attributes, "free_license_remove_link") {
            String::new()
        } else {
            caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
        }
    });
    let text = re_tag().replace_all(&without_controls, "");
    let decoded = html_decode(&text);
    let collapsed = re_whitespace().replace_all(&decoded, " ");
    collapsed.trim().to_string()
}

/// Minimal HTML decode compatible with `WebUtility.HtmlDecode` for the entities
/// seen in Steam pages.
pub(crate) fn html_decode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while let Some(rel) = input[i..].find('&') {
        let start = i + rel;
        out.push_str(&input[i..start]);
        if let Some(semi_rel) = input[start..].find(';') {
            let semi = start + semi_rel;
            let entity = &input[start + 1..semi];
            if let Some(decoded) = decode_html_entity(entity) {
                out.push_str(&decoded);
                i = semi + 1;
                continue;
            }
        }
        out.push('&');
        i = start + 1;
    }
    out.push_str(&input[i..]);
    out
}

fn decode_html_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    let value = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "hellip" => "\u{2026}",
        "mdash" => "\u{2014}",
        "ndash" => "\u{2013}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "times" => "\u{00D7}",
        _ => return None,
    };
    Some(value.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parses_gcpd_cooldown_future_and_never() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        let with_cooldown = r#"<html><table class="generic_kv_table">
            <tr><th>Competitive Cooldown Expiration</th><th>Competitive Cooldown Level</th><th>Acknowledged</th></tr>
            <tr><td>2026-12-20 12:00:00 GMT</td><td>2</td><td>Yes</td></tr>
        </table></html>"#;
        assert_eq!(parse_gcpd_cooldown_seconds(with_cooldown, now), Some(7200));

        let never = r#"<html><table class="generic_kv_table">
            <tr><th>Competitive Cooldown Expiration</th><th>Competitive Cooldown Level</th><th>Acknowledged</th></tr>
            <tr><td>Never</td><td></td><td>No</td></tr>
        </table></html>"#;
        assert_eq!(parse_gcpd_cooldown_seconds(never, now), Some(0));

        let expired = r#"<html><table class="generic_kv_table">
            <tr><th>Competitive Cooldown Expiration</th><th>Competitive Cooldown Level</th><th>Acknowledged</th></tr>
            <tr><td>2026-12-20 09:00:00 GMT</td><td>1</td><td>Yes</td></tr>
        </table></html>"#;
        assert_eq!(parse_gcpd_cooldown_seconds(expired, now), Some(0));

        assert_eq!(parse_gcpd_cooldown_seconds("<html><body>login</body></html>", now), None);
    }

    #[test]
    fn parses_profile_xml_vac() {
        assert_eq!(
            parse_profile_xml_vac("<profile><vacBanned>0</vacBanned></profile>"),
            Some(0)
        );
        assert_eq!(
            parse_profile_xml_vac("<profile><vacBanned>1</vacBanned></profile>"),
            Some(1)
        );
        assert_eq!(
            parse_profile_xml_vac("<profile><privacyState>private</privacyState></profile>"),
            None
        );
    }
}
