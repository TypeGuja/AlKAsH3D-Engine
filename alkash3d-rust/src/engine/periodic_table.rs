//! Element identities and abridged standard atomic weights used by engine
//! chemistry. Weights follow CIAAW's 2024 abridged table; radioactive elements
//! without a standard atomic weight use `None` and need an explicit isotope.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeriodicElement {
    pub atomic_number: u8,
    pub symbol: &'static str,
    pub name: &'static str,
    /// Abridged standard atomic weight in g/mol, when defined for normal
    /// terrestrial material. This is a convenience mass, not an isotope mass.
    pub standard_atomic_weight_g_mol: Option<f64>,
    pub period: u8,
    /// IUPAC group 1–18; 0 denotes the f-block placement convention.
    pub group: u8,
}

macro_rules! e {
    ($z:expr, $s:expr, $n:expr, $m:expr, $p:expr, $g:expr) => {
        PeriodicElement { atomic_number: $z, symbol: $s, name: $n,
            standard_atomic_weight_g_mol: $m, period: $p, group: $g }
    };
}

pub const PERIODIC_TABLE: [PeriodicElement; 118] = [
    e!(1,"H","Hydrogen",Some(1.0080),1,1), e!(2,"He","Helium",Some(4.0026),1,18),
    e!(3,"Li","Lithium",Some(6.94),2,1), e!(4,"Be","Beryllium",Some(9.0122),2,2),
    e!(5,"B","Boron",Some(10.81),2,13), e!(6,"C","Carbon",Some(12.011),2,14),
    e!(7,"N","Nitrogen",Some(14.007),2,15), e!(8,"O","Oxygen",Some(15.999),2,16),
    e!(9,"F","Fluorine",Some(18.998),2,17), e!(10,"Ne","Neon",Some(20.180),2,18),
    e!(11,"Na","Sodium",Some(22.990),3,1), e!(12,"Mg","Magnesium",Some(24.305),3,2),
    e!(13,"Al","Aluminium",Some(26.982),3,13), e!(14,"Si","Silicon",Some(28.085),3,14),
    e!(15,"P","Phosphorus",Some(30.974),3,15), e!(16,"S","Sulfur",Some(32.06),3,16),
    e!(17,"Cl","Chlorine",Some(35.45),3,17), e!(18,"Ar","Argon",Some(39.95),3,18),
    e!(19,"K","Potassium",Some(39.098),4,1), e!(20,"Ca","Calcium",Some(40.078),4,2),
    e!(21,"Sc","Scandium",Some(44.956),4,3), e!(22,"Ti","Titanium",Some(47.867),4,4),
    e!(23,"V","Vanadium",Some(50.942),4,5), e!(24,"Cr","Chromium",Some(51.996),4,6),
    e!(25,"Mn","Manganese",Some(54.938),4,7), e!(26,"Fe","Iron",Some(55.845),4,8),
    e!(27,"Co","Cobalt",Some(58.933),4,9), e!(28,"Ni","Nickel",Some(58.693),4,10),
    e!(29,"Cu","Copper",Some(63.546),4,11), e!(30,"Zn","Zinc",Some(65.38),4,12),
    e!(31,"Ga","Gallium",Some(69.723),4,13), e!(32,"Ge","Germanium",Some(72.630),4,14),
    e!(33,"As","Arsenic",Some(74.922),4,15), e!(34,"Se","Selenium",Some(78.971),4,16),
    e!(35,"Br","Bromine",Some(79.904),4,17), e!(36,"Kr","Krypton",Some(83.798),4,18),
    e!(37,"Rb","Rubidium",Some(85.468),5,1), e!(38,"Sr","Strontium",Some(87.62),5,2),
    e!(39,"Y","Yttrium",Some(88.906),5,3), e!(40,"Zr","Zirconium",Some(91.222),5,4),
    e!(41,"Nb","Niobium",Some(92.906),5,5), e!(42,"Mo","Molybdenum",Some(95.95),5,6),
    e!(43,"Tc","Technetium",None,5,7), e!(44,"Ru","Ruthenium",Some(101.07),5,8),
    e!(45,"Rh","Rhodium",Some(102.91),5,9), e!(46,"Pd","Palladium",Some(106.42),5,10),
    e!(47,"Ag","Silver",Some(107.87),5,11), e!(48,"Cd","Cadmium",Some(112.41),5,12),
    e!(49,"In","Indium",Some(114.82),5,13), e!(50,"Sn","Tin",Some(118.71),5,14),
    e!(51,"Sb","Antimony",Some(121.76),5,15), e!(52,"Te","Tellurium",Some(127.60),5,16),
    e!(53,"I","Iodine",Some(126.90),5,17), e!(54,"Xe","Xenon",Some(131.29),5,18),
    e!(55,"Cs","Caesium",Some(132.91),6,1), e!(56,"Ba","Barium",Some(137.33),6,2),
    e!(57,"La","Lanthanum",Some(138.91),6,3), e!(58,"Ce","Cerium",Some(140.12),6,0),
    e!(59,"Pr","Praseodymium",Some(140.91),6,0), e!(60,"Nd","Neodymium",Some(144.24),6,0),
    e!(61,"Pm","Promethium",None,6,0), e!(62,"Sm","Samarium",Some(150.36),6,0),
    e!(63,"Eu","Europium",Some(151.96),6,0), e!(64,"Gd","Gadolinium",Some(157.25),6,0),
    e!(65,"Tb","Terbium",Some(158.93),6,0), e!(66,"Dy","Dysprosium",Some(162.50),6,0),
    e!(67,"Ho","Holmium",Some(164.93),6,0), e!(68,"Er","Erbium",Some(167.26),6,0),
    e!(69,"Tm","Thulium",Some(168.93),6,0), e!(70,"Yb","Ytterbium",Some(173.05),6,0),
    e!(71,"Lu","Lutetium",Some(174.97),6,0), e!(72,"Hf","Hafnium",Some(178.49),6,4),
    e!(73,"Ta","Tantalum",Some(180.95),6,5), e!(74,"W","Tungsten",Some(183.84),6,6),
    e!(75,"Re","Rhenium",Some(186.21),6,7), e!(76,"Os","Osmium",Some(190.23),6,8),
    e!(77,"Ir","Iridium",Some(192.22),6,9), e!(78,"Pt","Platinum",Some(195.08),6,10),
    e!(79,"Au","Gold",Some(196.97),6,11), e!(80,"Hg","Mercury",Some(200.59),6,12),
    e!(81,"Tl","Thallium",Some(204.38),6,13), e!(82,"Pb","Lead",Some(207.2),6,14),
    e!(83,"Bi","Bismuth",Some(208.98),6,15), e!(84,"Po","Polonium",None,6,16),
    e!(85,"At","Astatine",None,6,17), e!(86,"Rn","Radon",None,6,18),
    e!(87,"Fr","Francium",None,7,1), e!(88,"Ra","Radium",None,7,2),
    e!(89,"Ac","Actinium",None,7,3), e!(90,"Th","Thorium",Some(232.04),7,0),
    e!(91,"Pa","Protactinium",Some(231.04),7,0), e!(92,"U","Uranium",Some(238.03),7,0),
    e!(93,"Np","Neptunium",None,7,0), e!(94,"Pu","Plutonium",None,7,0),
    e!(95,"Am","Americium",None,7,0), e!(96,"Cm","Curium",None,7,0),
    e!(97,"Bk","Berkelium",None,7,0), e!(98,"Cf","Californium",None,7,0),
    e!(99,"Es","Einsteinium",None,7,0), e!(100,"Fm","Fermium",None,7,0),
    e!(101,"Md","Mendelevium",None,7,0), e!(102,"No","Nobelium",None,7,0),
    e!(103,"Lr","Lawrencium",None,7,0), e!(104,"Rf","Rutherfordium",None,7,4),
    e!(105,"Db","Dubnium",None,7,5), e!(106,"Sg","Seaborgium",None,7,6),
    e!(107,"Bh","Bohrium",None,7,7), e!(108,"Hs","Hassium",None,7,8),
    e!(109,"Mt","Meitnerium",None,7,9), e!(110,"Ds","Darmstadtium",None,7,10),
    e!(111,"Rg","Roentgenium",None,7,11), e!(112,"Cn","Copernicium",None,7,12),
    e!(113,"Nh","Nihonium",None,7,13), e!(114,"Fl","Flerovium",None,7,14),
    e!(115,"Mc","Moscovium",None,7,15), e!(116,"Lv","Livermorium",None,7,16),
    e!(117,"Ts","Tennessine",None,7,17), e!(118,"Og","Oganesson",None,7,18),
];

pub fn element_by_atomic_number(atomic_number: u8) -> Option<&'static PeriodicElement> {
    atomic_number.checked_sub(1).and_then(|index| PERIODIC_TABLE.get(index as usize))
}

pub fn element_by_symbol(symbol: &str) -> Option<&'static PeriodicElement> {
    PERIODIC_TABLE.iter().find(|element| element.symbol.eq_ignore_ascii_case(symbol))
}

/// Element counts in one molecule, indexed by atomic number minus one.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementalComposition {
    pub atom_counts: [f64; 118],
}

impl Default for ElementalComposition {
    fn default() -> Self { Self { atom_counts: [0.0; 118] } }
}

impl ElementalComposition {
    /// Parse a chemical formula into element counts using this table. Supports
    /// normal element symbols, integer/fractional counts and nested round
    /// groups, for example `C8H18`, `C2H5OH` and `(CH2)4`. Isotopes can still
    /// be supplied through `molar_mass_kg_per_mol_with_isotope_masses`.
    pub fn from_formula(formula: &str) -> Result<Self, &'static str> {
        let bytes = formula.as_bytes();
        let mut cursor = 0;
        let atom_counts = parse_formula_group(bytes, &mut cursor, false, 0)?;
        skip_formula_whitespace(bytes, &mut cursor);
        if cursor != bytes.len() {
            return Err("chemical formula contains an unexpected character");
        }
        if atom_counts.iter().all(|count| *count == 0.0) {
            return Err("chemical formula must contain at least one element");
        }
        Ok(Self { atom_counts })
    }

    pub fn set(&mut self, atomic_number: u8, count: f64) -> Result<(), &'static str> {
        let Some(index) = atomic_number.checked_sub(1).map(usize::from) else {
            return Err("atomic number must be in the range 1..=118");
        };
        if index >= self.atom_counts.len() || !count.is_finite() || count < 0.0 {
            return Err("element count must be finite and nonnegative");
        }
        self.atom_counts[index] = count;
        Ok(())
    }

    /// Return molecular mass in kg/mol. Radioactive elements without a
    /// standard weight must be supplied as an explicit isotope by the caller.
    pub fn molar_mass_kg_per_mol(&self) -> Result<f64, &'static str> {
        self.molar_mass_kg_per_mol_with_isotope_masses(&[None; 118])
    }

    /// Same as `molar_mass_kg_per_mol`, with optional isotope masses in
    /// kg/mol indexed by atomic number minus one. Supply an override for each
    /// radioactive element whose standard atomic weight is undefined.
    pub fn molar_mass_kg_per_mol_with_isotope_masses(
        &self,
        isotope_molar_masses_kg_mol: &[Option<f64>; 118],
    ) -> Result<f64, &'static str> {
        let mut mass_kg_per_mol = 0.0;
        let mut has_atoms = false;
        for (index, count) in self.atom_counts.iter().copied().enumerate() {
            if !count.is_finite() || count < 0.0 {
                return Err("element count must be finite and nonnegative");
            }
            if count == 0.0 { continue; }
            has_atoms = true;
            let atomic_mass_kg_per_mol = match isotope_molar_masses_kg_mol[index] {
                Some(mass) if mass.is_finite() && mass > 0.0 => mass,
                Some(_) => return Err("isotope molar mass must be finite and positive"),
                None => PERIODIC_TABLE[index].standard_atomic_weight_g_mol
                    .ok_or("formula uses an element that needs an explicit isotope mass")?
                    * 0.001,
            };
            mass_kg_per_mol += count * atomic_mass_kg_per_mol;
        }
        if !has_atoms || !mass_kg_per_mol.is_finite() || mass_kg_per_mol <= 0.0 {
            return Err("formula must contain at least one supported atom");
        }
        Ok(mass_kg_per_mol)
    }
}

fn skip_formula_whitespace(bytes: &[u8], cursor: &mut usize) {
    while bytes.get(*cursor).is_some_and(u8::is_ascii_whitespace) {
        *cursor += 1;
    }
}

fn parse_formula_group(
    bytes: &[u8],
    cursor: &mut usize,
    nested: bool,
    depth: usize,
) -> Result<[f64; 118], &'static str> {
    if depth > 16 {
        return Err("chemical formula groups are nested too deeply");
    }
    let mut counts = [0.0_f64; 118];
    let mut found_term = false;
    loop {
        skip_formula_whitespace(bytes, cursor);
        let Some(&character) = bytes.get(*cursor) else {
            if nested {
                return Err("chemical formula has an unclosed group");
            }
            break;
        };
        if character == b')' {
            if !nested {
                return Err("chemical formula has an unmatched closing parenthesis");
            }
            *cursor += 1;
            break;
        }

        let mut term = [0.0_f64; 118];
        if character == b'(' {
            *cursor += 1;
            term = parse_formula_group(bytes, cursor, true, depth + 1)?;
        } else if character.is_ascii_uppercase() {
            let start = *cursor;
            *cursor += 1;
            while bytes.get(*cursor).is_some_and(u8::is_ascii_lowercase) {
                *cursor += 1;
            }
            let symbol = std::str::from_utf8(&bytes[start..*cursor])
                .map_err(|_| "chemical formula contains a non-ASCII element symbol")?;
            let element = element_by_symbol(symbol)
                .ok_or("chemical formula contains an unknown element symbol")?;
            term[usize::from(element.atomic_number - 1)] = 1.0;
        } else {
            return Err("chemical formula expected an element symbol or group");
        }

        let multiplier = parse_formula_multiplier(bytes, cursor)?;
        for (total, amount) in counts.iter_mut().zip(term) {
            *total += amount * multiplier;
            if !total.is_finite() || *total > 1.0e12 {
                return Err("chemical formula atom count exceeds the supported range");
            }
        }
        found_term = true;
    }
    if !found_term {
        return Err("chemical formula contains an empty group");
    }
    Ok(counts)
}

fn parse_formula_multiplier(bytes: &[u8], cursor: &mut usize) -> Result<f64, &'static str> {
    let start = *cursor;
    while bytes.get(*cursor).is_some_and(u8::is_ascii_digit) {
        *cursor += 1;
    }
    if bytes.get(*cursor) == Some(&b'.') {
        *cursor += 1;
        let fractional_start = *cursor;
        while bytes.get(*cursor).is_some_and(u8::is_ascii_digit) {
            *cursor += 1;
        }
        if fractional_start == *cursor {
            return Err("chemical formula decimal count needs digits after the point");
        }
    }
    if start == *cursor {
        return Ok(1.0);
    }
    let text = std::str::from_utf8(&bytes[start..*cursor])
        .map_err(|_| "chemical formula multiplier is invalid")?;
    let multiplier = text.parse::<f64>()
        .map_err(|_| "chemical formula multiplier is invalid")?;
    if !multiplier.is_finite() || multiplier <= 0.0 || multiplier > 1.0e12 {
        return Err("chemical formula multiplier must be positive and within range");
    }
    Ok(multiplier)
}
