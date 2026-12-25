//! Armor and anti-tank reference: will this weapon go through that vehicle from this side at this
//! angle. A quick lookup for the squad lead, not a simulation of Squad's damage model.
//!
//! Sources. Every penetration and armor figure below is an ESTIMATE in millimetres of rolled
//! homogeneous armor (RHA) from open published real-world figures: maker brochures for the
//! launchers (Saab AT4 and Carl Gustaf, Nammo M72, Saab/Thales NLAW, KBP Kornet, Raytheon TOW) and
//! the usual open-source armor estimates for the vehicles. They were not checked against the game
//! files, the Squad Wiki or SquadArmor, so where Squad's own values differ, the game is right and
//! these are wrong. Guesses with no published figure behind them are marked "guess".
//!
//! Method. A plate of thickness `t` hit `theta` degrees off square presents `t / cos(theta)` of
//! armor along the shot (the line-of-sight thickness). The chance is a smooth step around
//! penetration = armor (a guess at shot-to-shot spread, not a game value): 50% when they are equal.

/// How the warhead or round defeats armor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One shaped charge: reactive armor (ERA) blunts it.
    Heat,
    /// Two shaped charges, the first sets off the ERA tile: ERA does nothing.
    Tandem,
    /// Flies over and fires down into the roof (NLAW overfly top attack): side and angle don't matter.
    TopAttack,
    /// A solid round (sabot, armor piercing): stopped by angle sooner, heavy ERA takes some off.
    Kinetic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weapon {
    M72Law,
    At4,
    Rpg7Heat,
    Rpg7Tandem,
    Rpg26,
    Rpg28,
    GustafHeat,
    GustafTandem,
    Nlaw,
    Tow,
    Kornet,
    Ap30,
    Apfsds120,
    Apfsds125,
}

pub struct WeaponSpec {
    pub name: &'static str,
    pub kind: Kind,
    /// Penetration (mm RHA). For tandem and ATGM warheads, behind the ERA.
    pub pen_mm: f32,
    /// Off-square angle (degrees) at and past which the hit skips off or fails to fuse.
    pub ricochet_deg: f32,
    /// Where the figure comes from.
    pub source: &'static str,
}

impl Weapon {
    pub const ALL: [Weapon; 14] = [
        Weapon::M72Law,
        Weapon::At4,
        Weapon::Rpg7Heat,
        Weapon::Rpg7Tandem,
        Weapon::Rpg26,
        Weapon::Rpg28,
        Weapon::GustafHeat,
        Weapon::GustafTandem,
        Weapon::Nlaw,
        Weapon::Tow,
        Weapon::Kornet,
        Weapon::Ap30,
        Weapon::Apfsds120,
        Weapon::Apfsds125,
    ];

    /// The pick lists, no more than 9 to a list so the number keys reach every row.
    pub const GROUPS: [(&'static str, &'static [Weapon]); 2] = [
        (
            "Launchers",
            &[
                Weapon::M72Law,
                Weapon::At4,
                Weapon::Rpg7Heat,
                Weapon::Rpg7Tandem,
                Weapon::Rpg26,
                Weapon::Rpg28,
                Weapon::GustafHeat,
                Weapon::GustafTandem,
                Weapon::Nlaw,
            ],
        ),
        ("Missiles and guns", &[Weapon::Tow, Weapon::Kornet, Weapon::Ap30, Weapon::Apfsds120, Weapon::Apfsds125]),
    ];

    pub fn spec(self) -> WeaponSpec {
        // Ricochet angles are guesses: shaped charges graze without fusing past about 75 degrees,
        // long sabot darts hold on to about 75, and full-calibre 30 mm shot skips from about 60.
        let w = |name, kind, pen_mm, ricochet_deg, source| WeaponSpec { name, kind, pen_mm, ricochet_deg, source };
        match self {
            Weapon::M72Law => w("M72 LAW", Kind::Heat, 300.0, 75.0, "Estimate: Nammo M72A7, about 300 mm"),
            Weapon::At4 => w("AT4 HEAT", Kind::Heat, 420.0, 75.0, "Estimate: Saab AT4 HEAT, 420 mm"),
            Weapon::Rpg7Heat => w("RPG-7 HEAT", Kind::Heat, 500.0, 75.0, "Estimate: PG-7VL, about 500 mm"),
            Weapon::Rpg7Tandem => w("RPG-7 tandem", Kind::Tandem, 600.0, 75.0, "Estimate: PG-7VR, about 600 mm behind ERA"),
            Weapon::Rpg26 => w("RPG-26", Kind::Heat, 440.0, 75.0, "Estimate: RPG-26, about 440 mm"),
            Weapon::Rpg28 => w("RPG-28", Kind::Tandem, 900.0, 75.0, "Estimate: RPG-28, 900 mm or more behind ERA"),
            Weapon::GustafHeat => w("Carl Gustaf HEAT", Kind::Heat, 400.0, 75.0, "Estimate: Saab HEAT 551, about 400 mm"),
            Weapon::GustafTandem => w("Carl Gustaf tandem", Kind::Tandem, 500.0, 75.0, "Estimate: Saab HEAT 751, 500 mm or more behind ERA"),
            Weapon::Nlaw => w("NLAW", Kind::TopAttack, 500.0, 90.0, "Estimate: NLAW overfly top attack, about 500 mm"),
            Weapon::Tow => w("TOW", Kind::Tandem, 900.0, 75.0, "Estimate: TOW-2A, about 900 mm behind ERA"),
            Weapon::Kornet => w("Kornet", Kind::Tandem, 1100.0, 75.0, "Estimate: 9M133 Kornet, 1100 to 1200 mm behind ERA"),
            Weapon::Ap30 => w("30 mm AP", Kind::Kinetic, 60.0, 60.0, "Estimate: 30 mm APDS at about 500 m"),
            Weapon::Apfsds120 => w("120 mm APFSDS", Kind::Kinetic, 700.0, 75.0, "Estimate: M829A2 or DM53, about 700 mm at 2 km"),
            Weapon::Apfsds125 => w("125 mm APFSDS", Kind::Kinetic, 600.0, 75.0, "Estimate: 3BM60, about 600 mm at 2 km"),
        }
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    /// Logistics trucks and technicals: no armor to speak of.
    Unarmored,
    /// MRAPs and scout cars.
    Light,
    Apc,
    Ifv,
    Mbt,
}

impl Class {
    pub fn label(self) -> &'static str {
        match self {
            Class::Unarmored => "Logi or tech",
            Class::Light => "MRAP or scout car",
            Class::Apc => "APC",
            Class::Ifv => "IFV",
            Class::Mbt => "MBT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Aspect {
    Front,
    Side,
    Rear,
    Turret,
}

impl Aspect {
    pub const ALL: [Aspect; 4] = [Aspect::Front, Aspect::Side, Aspect::Rear, Aspect::Turret];

    pub fn label(self) -> &'static str {
        match self {
            Aspect::Front => "Front",
            Aspect::Side => "Side",
            Aspect::Rear => "Rear",
            Aspect::Turret => "Turret",
        }
    }
}

/// One face of a vehicle: armor against solid rounds and against shaped charges (composite armor is
/// much better against the second), and whether reactive tiles cover it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plate {
    pub ke_mm: f32,
    pub ce_mm: f32,
    pub era: bool,
}

const fn plate(ke_mm: f32, ce_mm: f32, era: bool) -> Plate {
    Plate { ke_mm, ce_mm, era }
}

const fn steel(mm: f32) -> Plate {
    Plate { ke_mm: mm, ce_mm: mm, era: false }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    Logi,
    Technical,
    Mrap,
    Brdm,
    Btr80,
    Stryker,
    Bradley,
    Bmp2,
    Warrior,
    Abrams,
    T72b3,
    Leopard2a6,
}

pub struct TargetSpec {
    pub name: &'static str,
    pub class: Class,
    /// Front, side, rear, turret (or gun shield), at a square hit.
    pub plates: [Plate; 4],
    /// What a top attack hits.
    pub roof: Plate,
    /// Where to aim: ammunition, engine, wheels. From the real vehicle's layout; Squad's hit zones may differ.
    pub weak: &'static [&'static str],
    pub source: &'static str,
}

impl Target {
    pub const ALL: [Target; 12] = [
        Target::Logi,
        Target::Technical,
        Target::Mrap,
        Target::Brdm,
        Target::Btr80,
        Target::Stryker,
        Target::Bradley,
        Target::Bmp2,
        Target::Warrior,
        Target::Abrams,
        Target::T72b3,
        Target::Leopard2a6,
    ];

    pub const GROUPS: [(&'static str, &'static [Target]); 2] = [
        ("Light", &[Target::Logi, Target::Technical, Target::Mrap, Target::Brdm, Target::Btr80, Target::Stryker]),
        ("Heavy", &[Target::Bradley, Target::Bmp2, Target::Warrior, Target::Abrams, Target::T72b3, Target::Leopard2a6]),
    ];

    pub fn spec(self) -> TargetSpec {
        match self {
            Target::Logi => TargetSpec {
                name: "Logi truck",
                class: Class::Unarmored,
                plates: [steel(5.0); 4],
                roof: steel(3.0),
                weak: &["Engine under the cab: a hit there stops it", "Supplies on the bed burn with it"],
                source: "Guess: sheet steel cab",
            },
            Target::Technical => TargetSpec {
                name: "Technical",
                class: Class::Unarmored,
                plates: [steel(3.0), steel(3.0), steel(3.0), steel(6.0)],
                roof: steel(2.0),
                weak: &["Engine at the front", "The gunner stands in the open"],
                source: "Guess: pickup body, gun shield",
            },
            Target::Mrap => TargetSpec {
                name: "MRAP",
                class: Class::Light,
                plates: [steel(25.0), steel(20.0), steel(15.0), steel(15.0)],
                roof: steel(15.0),
                weak: &["Engine at the front", "Wheels: shoot them off to stop it"],
                source: "Estimate: M-ATV class, rifle and splinter proof",
            },
            Target::Brdm => TargetSpec {
                name: "BRDM-2",
                class: Class::Light,
                plates: [steel(14.0), steel(7.0), steel(7.0), steel(7.0)],
                roof: steel(7.0),
                weak: &["Engine at the rear", "Thin all round: heavy machine guns go through"],
                source: "Estimate: BRDM-2, 14 mm front, 7 mm sides",
            },
            Target::Btr80 => TargetSpec {
                name: "BTR-80",
                class: Class::Apc,
                plates: [steel(12.0), steel(8.0), steel(7.0), steel(7.0)],
                roof: steel(7.0),
                weak: &["Engine at the rear", "Fuel tanks low along the sides", "Wheels"],
                source: "Estimate: BTR-80, about 10 mm front, 7 mm sides",
            },
            Target::Stryker => TargetSpec {
                name: "Stryker",
                class: Class::Apc,
                plates: [steel(30.0), steel(20.0), steel(15.0), steel(10.0)],
                roof: steel(12.0),
                weak: &["Engine front right, beside the driver", "Wheels", "Remote weapon station on the roof"],
                source: "Estimate: Stryker ICV with add-on armor, 14.5 mm proof front",
            },
            Target::Bradley => TargetSpec {
                name: "Bradley",
                class: Class::Ifv,
                plates: [plate(60.0, 80.0, false), plate(35.0, 45.0, false), steel(25.0), plate(50.0, 60.0, false)],
                roof: steel(25.0),
                weak: &["Engine front right", "Ammunition in the turret basket and hull rear", "TOW launcher on the turret's left"],
                source: "Estimate: M2A3, spaced laminate on aluminium",
            },
            Target::Bmp2 => TargetSpec {
                name: "BMP-2",
                class: Class::Ifv,
                plates: [steel(40.0), steel(18.0), steel(16.0), steel(30.0)],
                roof: steel(10.0),
                weak: &["Ammunition round the turret ring", "Fuel tanks in the rear doors", "Engine front right"],
                source: "Estimate: BMP-2, 30 mm proof front, 16 to 18 mm sides",
            },
            Target::Warrior => TargetSpec {
                name: "Warrior",
                class: Class::Ifv,
                plates: [steel(50.0), steel(30.0), steel(20.0), steel(40.0)],
                roof: steel(20.0),
                weak: &["Engine front right", "Rear door"],
                source: "Estimate: Warrior with add-on armor",
            },
            Target::Abrams => TargetSpec {
                name: "M1A2 Abrams",
                class: Class::Mbt,
                plates: [plate(600.0, 900.0, false), plate(80.0, 120.0, false), steel(40.0), plate(900.0, 1300.0, false)],
                roof: steel(40.0),
                weak: &["Turret bustle ammunition at the rear of the turret", "Engine deck at the rear", "Turret ring and lower front hull"],
                source: "Estimate: M1A2 SEP open-source figures",
            },
            Target::T72b3 => TargetSpec {
                name: "T-72B3",
                class: Class::Mbt,
                plates: [plate(450.0, 600.0, true), plate(80.0, 80.0, true), steel(40.0), plate(480.0, 650.0, true)],
                roof: plate(40.0, 40.0, true),
                weak: &["Autoloader ammunition under the turret: low side hits, below the road wheels' top", "Engine at the rear", "Turret ring"],
                source: "Estimate: T-72B composite, Kontakt-5 tiles counted as ERA",
            },
            Target::Leopard2a6 => TargetSpec {
                name: "Leopard 2A6",
                class: Class::Mbt,
                plates: [plate(620.0, 1000.0, false), plate(80.0, 130.0, false), steel(40.0), plate(920.0, 1500.0, false)],
                roof: steel(40.0),
                weak: &["Hull ammunition front left, beside the driver", "Engine at the rear", "Turret ring"],
                source: "Estimate: Leopard 2A6 open-source figures",
            },
        }
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }
}

/// What reactive armor leaves of a hit's penetration. Guesses on the open estimates for Kontakt-5
/// class tiles: about half of a single shaped charge, a fifth of a sabot dart.
pub fn era_factor(kind: Kind) -> f32 {
    match kind {
        Kind::Heat | Kind::TopAttack => 0.5,
        Kind::Tandem => 1.0,
        Kind::Kinetic => 0.8,
    }
}

/// Armor along the shot through a plate `t` mm thick hit `angle_deg` off square: t / cos(theta).
/// The angle is held to 0..85 degrees, where the figure is still finite.
pub fn effective_thickness(t: f32, angle_deg: f32) -> f32 {
    t / angle_deg.clamp(0.0, 85.0).to_radians().cos()
}

/// Chance of going through for penetration over armor (a guess at shot-to-shot spread): 50% when
/// equal, 84% at 1.1, 97% at 1.2.
pub fn chance(ratio: f32) -> f32 {
    1.0 / (1.0 + (-(ratio - 1.0) / 0.06).exp())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Penetrates,
    Marginal,
    /// Hits squarely enough but the armor holds.
    Stopped,
    /// Too far off square: skips off or doesn't fuse.
    Ricochet,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Penetrates => "Penetrates",
            Verdict::Marginal => "Marginal",
            Verdict::Stopped => "Does not penetrate",
            Verdict::Ricochet => "Ricochet",
        }
    }
}

/// One hit worked out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub aspect: Aspect,
    /// Penetration after any ERA (mm RHA).
    pub pen_mm: f32,
    /// The plate's thickness at a square hit, against this kind of round (mm RHA).
    pub armor_mm: f32,
    /// Armor along the shot (mm RHA).
    pub effective_mm: f32,
    /// The angle used: 0 for a top attack.
    pub angle_deg: f32,
    pub era: bool,
    /// It went in through the roof.
    pub top: bool,
    pub chance: f32,
    pub verdict: Verdict,
}

/// Work out one hit. A top attack ignores the side and angle and meets the roof.
pub fn hit(weapon: Weapon, target: Target, aspect: Aspect, angle_deg: f32) -> Hit {
    let w = weapon.spec();
    let t = target.spec();
    let top = w.kind == Kind::TopAttack;
    let p = if top { t.roof } else { t.plates[aspect as usize] };
    let angle = if top { 0.0 } else { angle_deg.clamp(0.0, 85.0) };
    let armor_mm = if w.kind == Kind::Kinetic { p.ke_mm } else { p.ce_mm };
    let pen_mm = if p.era { w.pen_mm * era_factor(w.kind) } else { w.pen_mm };
    let effective_mm = effective_thickness(armor_mm, angle);
    let (chance, verdict) = if angle >= w.ricochet_deg {
        (0.0, Verdict::Ricochet)
    } else {
        let c = chance(pen_mm / effective_mm.max(0.1));
        let v = if c >= 0.8 {
            Verdict::Penetrates
        } else if c >= 0.2 {
            Verdict::Marginal
        } else {
            Verdict::Stopped
        };
        (c, v)
    };
    Hit { aspect, pen_mm, armor_mm, effective_mm, angle_deg: angle, era: p.era, top, chance, verdict }
}

/// The same shot against all four faces.
pub fn table(weapon: Weapon, target: Target, angle_deg: f32) -> [Hit; 4] {
    Aspect::ALL.map(|a| hit(weapon, target, a, angle_deg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn line_of_sight_thickness() {
        // cos 60 = 0.5, cos 45 = 0.7071
        assert!(close(effective_thickness(100.0, 0.0), 100.0, 1e-4));
        assert!(close(effective_thickness(100.0, 60.0), 200.0, 1e-3));
        assert!(close(effective_thickness(100.0, 45.0), 141.42, 0.01));
        // held at 85: 100 / cos 85 = 100 / 0.08716 = 1147.4
        assert!(close(effective_thickness(100.0, 89.0), 1147.4, 0.5));
        assert!(close(effective_thickness(100.0, -10.0), 100.0, 1e-4));
    }

    #[test]
    fn chance_steps_around_equal() {
        assert!(close(chance(1.0), 0.5, 1e-6));
        // 1 / (1 + e^(-0.1 / 0.06)) = 1 / (1 + 0.1889) = 0.841
        assert!(close(chance(1.1), 0.841, 0.001));
        assert!(close(chance(0.9), 0.159, 0.001));
        assert!(chance(3.0) > 0.999 && chance(0.2) < 0.001);
    }

    #[test]
    fn a_launcher_goes_through_ifv_sides() {
        // AT4 420 mm against the BMP-2's 18 mm side, square on
        let h = hit(Weapon::At4, Target::Bmp2, Aspect::Side, 0.0);
        assert_eq!(h.verdict, Verdict::Penetrates);
        assert!(close(h.effective_mm, 18.0, 1e-4) && h.chance > 0.999);
        // M72 300 mm at 60 degrees on the Bradley's 45 mm side: 90 mm along the shot, still through
        let h = hit(Weapon::M72Law, Target::Bradley, Aspect::Side, 60.0);
        assert!(close(h.effective_mm, 90.0, 0.01));
        assert_eq!(h.verdict, Verdict::Penetrates);
    }

    #[test]
    fn era_blunts_single_charges_but_not_tandems() {
        // RPG-7 HEAT 500 mm against the T-72B3 front (600 mm, ERA): 250 mm left, stopped
        let h = hit(Weapon::Rpg7Heat, Target::T72b3, Aspect::Front, 0.0);
        assert!(h.era && close(h.pen_mm, 250.0, 1e-3));
        assert_eq!(h.verdict, Verdict::Stopped);
        // PG-7VR tandem 600 mm against the same 600 mm: ratio 1, a coin toss
        let h = hit(Weapon::Rpg7Tandem, Target::T72b3, Aspect::Front, 0.0);
        assert!(close(h.pen_mm, 600.0, 1e-3) && close(h.chance, 0.5, 1e-4));
        assert_eq!(h.verdict, Verdict::Marginal);
        // 120 mm sabot 700 mm: 0.8 through the ERA is 560 mm against 450 KE, ratio 1.244
        let h = hit(Weapon::Apfsds120, Target::T72b3, Aspect::Front, 0.0);
        assert!(close(h.pen_mm, 560.0, 1e-3) && close(h.armor_mm, 450.0, 1e-3));
        assert_eq!(h.verdict, Verdict::Penetrates);
    }

    #[test]
    fn composite_armor_is_better_against_shaped_charges() {
        // Kornet 1100 mm: through the Abrams hull front (900 CE, ratio 1.22), not the turret (1300, 0.846)
        assert_eq!(hit(Weapon::Kornet, Target::Abrams, Aspect::Front, 0.0).verdict, Verdict::Penetrates);
        let turret = hit(Weapon::Kornet, Target::Abrams, Aspect::Turret, 0.0);
        assert!(close(turret.armor_mm, 1300.0, 1e-3));
        assert_eq!(turret.verdict, Verdict::Stopped);
        // the same front against a sabot uses the KE figure
        assert!(close(hit(Weapon::Apfsds125, Target::Abrams, Aspect::Front, 0.0).armor_mm, 600.0, 1e-3));
        // 125 mm 600 mm against the Leopard's 920 mm turret: no
        assert_eq!(hit(Weapon::Apfsds125, Target::Leopard2a6, Aspect::Turret, 0.0).verdict, Verdict::Stopped);
    }

    #[test]
    fn angle_turns_a_sure_hit_marginal_then_into_a_ricochet() {
        // 30 mm AP 60 mm against the BMP-2 front, 40 mm
        assert_eq!(hit(Weapon::Ap30, Target::Bmp2, Aspect::Front, 0.0).verdict, Verdict::Penetrates);
        // at 45 degrees 40 / 0.7071 = 56.57 mm: ratio 1.0607, chance 1 / (1 + e^(-1.011)) = 0.733
        let h = hit(Weapon::Ap30, Target::Bmp2, Aspect::Front, 45.0);
        assert!(close(h.effective_mm, 56.57, 0.01));
        assert!(close(h.chance, 0.733, 0.002), "{}", h.chance);
        assert_eq!(h.verdict, Verdict::Marginal);
        // at 65 degrees, past its 60 degree limit, it skips off
        let h = hit(Weapon::Ap30, Target::Bmp2, Aspect::Front, 65.0);
        assert_eq!((h.verdict, h.chance), (Verdict::Ricochet, 0.0));
        // a launcher on the slider's last notch grazes
        assert_eq!(hit(Weapon::At4, Target::Logi, Aspect::Side, 75.0).verdict, Verdict::Ricochet);
    }

    #[test]
    fn top_attack_meets_the_roof_whatever_the_side() {
        let all = table(Weapon::Nlaw, Target::Abrams, 70.0);
        for h in all {
            assert!(h.top && h.angle_deg == 0.0 && close(h.armor_mm, 40.0, 1e-3));
            assert_eq!(h.verdict, Verdict::Penetrates);
        }
        assert_eq!(all.map(|h| h.aspect), Aspect::ALL);
        // the T-72B3 roof has tiles: 500 * 0.5 = 250 mm, still through 40 mm
        let h = hit(Weapon::Nlaw, Target::T72b3, Aspect::Front, 0.0);
        assert!(h.era && close(h.pen_mm, 250.0, 1e-3) && h.verdict == Verdict::Penetrates);
    }

    #[test]
    fn every_entry_is_complete_and_lists_fit_the_number_keys() {
        for w in Weapon::ALL {
            let s = w.spec();
            assert!(!s.name.is_empty() && s.pen_mm > 0.0 && s.source.starts_with("Estimate"), "{}", s.name);
        }
        for t in Target::ALL {
            let s = t.spec();
            assert!(!s.weak.is_empty(), "{}", s.name);
            assert!(s.source.starts_with("Estimate") || s.source.starts_with("Guess"), "{}", s.name);
            assert!(s.plates.iter().all(|p| p.ke_mm > 0.0 && p.ce_mm >= p.ke_mm), "{}", s.name);
            assert!(s.roof.ke_mm > 0.0);
        }
        for (_, g) in Weapon::GROUPS {
            assert!(g.len() <= 9);
        }
        for (_, g) in Target::GROUPS {
            assert!(g.len() <= 9);
        }
        // every entry sits in exactly one group
        let ws: Vec<Weapon> = Weapon::GROUPS.iter().flat_map(|g| g.1.iter().copied()).collect();
        assert_eq!(ws.len(), Weapon::ALL.len());
        assert!(Weapon::ALL.iter().all(|w| ws.contains(w)));
        let ts: Vec<Target> = Target::GROUPS.iter().flat_map(|g| g.1.iter().copied()).collect();
        assert_eq!(ts.len(), Target::ALL.len());
        assert!(Target::ALL.iter().all(|t| ts.contains(t)));
    }

    #[test]
    fn unarmored_targets_fall_to_anything() {
        for w in Weapon::ALL {
            for a in Aspect::ALL {
                assert_eq!(hit(w, Target::Technical, a, 30.0).verdict, Verdict::Penetrates, "{}", w.name());
            }
        }
        assert_eq!(Target::Logi.spec().class.label(), "Logi or tech");
    }
}
