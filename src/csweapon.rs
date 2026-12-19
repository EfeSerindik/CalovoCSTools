//! CS2 weapon catalog and loadout slot groups (port of CsWeaponCatalog.cs).

use crate::i18n::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CsWeaponCategory {
    Pistol,
    Mid,
    Rifle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CsLoadoutGroup {
    StarterPistol,
    OtherPistol,
    Mid,
    Rifle,
}

impl CsLoadoutGroup {
    pub const EDITOR_GROUPS: [CsLoadoutGroup; 4] = [
        CsLoadoutGroup::StarterPistol,
        CsLoadoutGroup::OtherPistol,
        CsLoadoutGroup::Mid,
        CsLoadoutGroup::Rifle,
    ];

    pub fn title(&self) -> String {
        match self {
            CsLoadoutGroup::StarterPistol => t("Loadout_Group_Starter"),
            CsLoadoutGroup::OtherPistol => t("Loadout_Group_Other"),
            CsLoadoutGroup::Mid => t("Loadout_Group_Mid"),
            CsLoadoutGroup::Rifle => t("Loadout_Group_Rifle"),
        }
    }

    pub fn slots(&self) -> &'static [u32] {
        match self {
            CsLoadoutGroup::StarterPistol => &[2],
            CsLoadoutGroup::OtherPistol => &[3, 4, 5, 6],
            CsLoadoutGroup::Mid => &[8, 9, 10, 11, 12],
            CsLoadoutGroup::Rifle => &[14, 15, 16, 17, 18],
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CsWeapon {
    pub def: u32,
    pub class_name: &'static str,
    pub t: bool,
    pub ct: bool,
    pub icon_file: &'static str,
    pub starter: bool,
    pub category: CsWeaponCategory,
}

impl CsWeapon {
    fn name_key(&self) -> &'static str {
        match self.def {
            1 => "Weapon_1",
            2 => "Weapon_2",
            3 => "Weapon_3",
            4 => "Weapon_4",
            7 => "Weapon_7",
            8 => "Weapon_8",
            9 => "Weapon_9",
            10 => "Weapon_10",
            11 => "Weapon_11",
            13 => "Weapon_13",
            14 => "Weapon_14",
            16 => "Weapon_16",
            17 => "Weapon_17",
            19 => "Weapon_19",
            23 => "Weapon_23",
            24 => "Weapon_24",
            25 => "Weapon_25",
            26 => "Weapon_26",
            27 => "Weapon_27",
            28 => "Weapon_28",
            29 => "Weapon_29",
            30 => "Weapon_30",
            32 => "Weapon_32",
            33 => "Weapon_33",
            34 => "Weapon_34",
            35 => "Weapon_35",
            36 => "Weapon_36",
            38 => "Weapon_38",
            39 => "Weapon_39",
            40 => "Weapon_40",
            60 => "Weapon_60",
            61 => "Weapon_61",
            63 => "Weapon_63",
            64 => "Weapon_64",
            _ => "",
        }
    }

    pub fn localized_name(&self) -> String {
        let key = self.name_key();
        if key.is_empty() {
            t(&format!("Weapon_{}", self.def))
        } else {
            t(key)
        }
    }

    pub fn usable_by(&self, counter_terrorist: bool) -> bool {
        if counter_terrorist { self.ct } else { self.t }
    }

    pub fn group(&self) -> CsLoadoutGroup {
        match self.category {
            CsWeaponCategory::Pistol => {
                if self.starter {
                    CsLoadoutGroup::StarterPistol
                } else {
                    CsLoadoutGroup::OtherPistol
                }
            }
            CsWeaponCategory::Mid => CsLoadoutGroup::Mid,
            CsWeaponCategory::Rifle => CsLoadoutGroup::Rifle,
        }
    }
}

use CsWeaponCategory::{Mid, Pistol, Rifle};

pub static ALL: &[CsWeapon] = &[
    // Pistols
    CsWeapon { def: 1, class_name: "weapon_deagle", t: true, ct: true, icon_file: "deagle", starter: false, category: Pistol },
    CsWeapon { def: 2, class_name: "weapon_elite", t: true, ct: true, icon_file: "elite", starter: false, category: Pistol },
    CsWeapon { def: 3, class_name: "weapon_fiveseven", t: false, ct: true, icon_file: "fiveseven", starter: false, category: Pistol },
    CsWeapon { def: 4, class_name: "weapon_glock", t: true, ct: false, icon_file: "glock", starter: true, category: Pistol },
    CsWeapon { def: 30, class_name: "weapon_tec9", t: true, ct: false, icon_file: "tec9", starter: false, category: Pistol },
    CsWeapon { def: 32, class_name: "weapon_hkp2000", t: false, ct: true, icon_file: "hkp2000", starter: true, category: Pistol },
    CsWeapon { def: 36, class_name: "weapon_p250", t: true, ct: true, icon_file: "p250", starter: false, category: Pistol },
    CsWeapon { def: 61, class_name: "weapon_usp_silencer", t: false, ct: true, icon_file: "usp_silencer", starter: true, category: Pistol },
    CsWeapon { def: 63, class_name: "weapon_cz75a", t: true, ct: true, icon_file: "cz75a", starter: false, category: Pistol },
    CsWeapon { def: 64, class_name: "weapon_revolver", t: true, ct: true, icon_file: "revolver", starter: false, category: Pistol },
    // Mid
    CsWeapon { def: 17, class_name: "weapon_mac10", t: true, ct: false, icon_file: "mac10", starter: false, category: Mid },
    CsWeapon { def: 19, class_name: "weapon_p90", t: true, ct: true, icon_file: "p90", starter: false, category: Mid },
    CsWeapon { def: 23, class_name: "weapon_mp5sd", t: true, ct: true, icon_file: "mp5sd", starter: false, category: Mid },
    CsWeapon { def: 24, class_name: "weapon_ump45", t: true, ct: true, icon_file: "ump45", starter: false, category: Mid },
    CsWeapon { def: 25, class_name: "weapon_xm1014", t: true, ct: true, icon_file: "xm1014", starter: false, category: Mid },
    CsWeapon { def: 26, class_name: "weapon_bizon", t: true, ct: true, icon_file: "bizon", starter: false, category: Mid },
    CsWeapon { def: 27, class_name: "weapon_mag7", t: false, ct: true, icon_file: "mag7", starter: false, category: Mid },
    CsWeapon { def: 28, class_name: "weapon_negev", t: true, ct: true, icon_file: "negev", starter: false, category: Mid },
    CsWeapon { def: 29, class_name: "weapon_sawedoff", t: true, ct: false, icon_file: "sawedoff", starter: false, category: Mid },
    CsWeapon { def: 33, class_name: "weapon_mp7", t: true, ct: true, icon_file: "mp7", starter: false, category: Mid },
    CsWeapon { def: 34, class_name: "weapon_mp9", t: false, ct: true, icon_file: "mp9", starter: false, category: Mid },
    CsWeapon { def: 35, class_name: "weapon_nova", t: true, ct: true, icon_file: "nova", starter: false, category: Mid },
    CsWeapon { def: 14, class_name: "weapon_m249", t: true, ct: true, icon_file: "m249", starter: false, category: Mid },
    // Rifles
    CsWeapon { def: 7, class_name: "weapon_ak47", t: true, ct: false, icon_file: "ak47", starter: false, category: Rifle },
    CsWeapon { def: 8, class_name: "weapon_aug", t: false, ct: true, icon_file: "aug", starter: false, category: Rifle },
    CsWeapon { def: 9, class_name: "weapon_awp", t: true, ct: true, icon_file: "awp", starter: false, category: Rifle },
    CsWeapon { def: 10, class_name: "weapon_famas", t: false, ct: true, icon_file: "famas", starter: false, category: Rifle },
    CsWeapon { def: 11, class_name: "weapon_g3sg1", t: true, ct: false, icon_file: "g3sg1", starter: false, category: Rifle },
    CsWeapon { def: 13, class_name: "weapon_galilar", t: true, ct: false, icon_file: "galilar", starter: false, category: Rifle },
    CsWeapon { def: 16, class_name: "weapon_m4a1", t: false, ct: true, icon_file: "m4a1", starter: false, category: Rifle },
    CsWeapon { def: 38, class_name: "weapon_scar20", t: false, ct: true, icon_file: "scar20", starter: false, category: Rifle },
    CsWeapon { def: 39, class_name: "weapon_sg556", t: true, ct: false, icon_file: "sg556", starter: false, category: Rifle },
    CsWeapon { def: 40, class_name: "weapon_ssg08", t: true, ct: true, icon_file: "ssg08", starter: false, category: Rifle },
    CsWeapon { def: 60, class_name: "weapon_m4a1_silencer", t: false, ct: true, icon_file: "m4a1_silencer", starter: false, category: Rifle },
];

pub fn by_def(def: u32) -> Option<&'static CsWeapon> {
    ALL.iter().find(|w| w.def == def)
}

pub fn for_team_group(
    counter_terrorist: bool,
    group: CsLoadoutGroup,
) -> impl Iterator<Item = &'static CsWeapon> {
    ALL.iter()
        .filter(move |w| w.group() == group && w.usable_by(counter_terrorist))
}

pub fn group_for_slot(slot: u32) -> CsLoadoutGroup {
    match slot {
        2 => CsLoadoutGroup::StarterPistol,
        3..=6 => CsLoadoutGroup::OtherPistol,
        8..=12 => CsLoadoutGroup::Mid,
        14..=18 => CsLoadoutGroup::Rifle,
        _ => CsLoadoutGroup::OtherPistol,
    }
}

pub fn weapon_svg(icon_file: &str) -> Option<&'static str> {
    // Embed icons at compile time so the binary is self-contained.
    macro_rules! icon {
        ($name:literal) => {
            include_str!(concat!("../assets/weapons/", $name, ".svg"))
        };
    }
    Some(match icon_file {
        "deagle" => icon!("deagle"),
        "elite" => icon!("elite"),
        "fiveseven" => icon!("fiveseven"),
        "glock" => icon!("glock"),
        "tec9" => icon!("tec9"),
        "hkp2000" => icon!("hkp2000"),
        "p250" => icon!("p250"),
        "usp_silencer" => icon!("usp_silencer"),
        "cz75a" => icon!("cz75a"),
        "revolver" => icon!("revolver"),
        "mac10" => icon!("mac10"),
        "p90" => icon!("p90"),
        "mp5sd" => icon!("mp5sd"),
        "ump45" => icon!("ump45"),
        "xm1014" => icon!("xm1014"),
        "bizon" => icon!("bizon"),
        "mag7" => icon!("mag7"),
        "negev" => icon!("negev"),
        "sawedoff" => icon!("sawedoff"),
        "mp7" => icon!("mp7"),
        "mp9" => icon!("mp9"),
        "nova" => icon!("nova"),
        "m249" => icon!("m249"),
        "ak47" => icon!("ak47"),
        "aug" => icon!("aug"),
        "awp" => icon!("awp"),
        "famas" => icon!("famas"),
        "g3sg1" => icon!("g3sg1"),
        "galilar" => icon!("galilar"),
        "m4a1" => icon!("m4a1"),
        "scar20" => icon!("scar20"),
        "sg556" => icon!("sg556"),
        "ssg08" => icon!("ssg08"),
        "m4a1_silencer" => icon!("m4a1_silencer"),
        _ => return None,
    })
}

/// Returns the embedded weapon SVG bytes for zero-copy native WinUI 3 rendering.
pub fn weapon_svg_bytes(icon_file: &str) -> Option<&'static [u8]> {
    weapon_svg(icon_file).map(str::as_bytes)
}
