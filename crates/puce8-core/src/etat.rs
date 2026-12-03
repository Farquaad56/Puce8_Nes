//! Sauvegardes d'etat : un seul parcours des champs sert a ecrire et a relire.
//!
//! Les structures sont declarees avec `etat_struct!`, qui les destructure entierement :
//! ajouter un champ sans dire s'il est sauvegarde ne compile pas.

const MAGIE: &[u8; 4] = b"P8ST";
/// A augmenter des que la liste ou l'ordre des champs change.
const VERSION: u8 = 1;
/// Magie, version, empreinte de la ROM, somme de controle du corps.
const ENTETE: usize = 4 + 1 + 8 + 8;

/// Raison d'un refus de chargement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErreurEtat {
    /// Pas un etat Puce8.
    Format,
    /// Etat ecrit par une autre version.
    Version(u8),
    /// Etat d'une autre ROM.
    AutreJeu,
    /// Contenu abime ou incomplet.
    Corrompu,
}

impl std::fmt::Display for ErreurEtat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ErreurEtat::Format => write!(f, "ce n'est pas un etat Puce8"),
            ErreurEtat::Version(v) => write!(f, "version d'etat {v} non prise en charge"),
            ErreurEtat::AutreJeu => write!(f, "etat d'un autre jeu"),
            ErreurEtat::Corrompu => write!(f, "etat corrompu"),
        }
    }
}

impl std::error::Error for ErreurEtat {}

/// FNV-1a 64 bits.
pub fn empreinte(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325, |h, &o| {
        (h ^ u64::from(o)).wrapping_mul(0x0000_0100_0000_01B3)
    })
}

pub(crate) fn emballer(rom: u64, corps: Vec<u8>) -> Vec<u8> {
    let mut s = Vec::with_capacity(ENTETE + corps.len());
    s.extend_from_slice(MAGIE);
    s.push(VERSION);
    s.extend_from_slice(&rom.to_le_bytes());
    s.extend_from_slice(&empreinte(&corps).to_le_bytes());
    s.extend(corps);
    s
}

pub(crate) fn deballer(rom: u64, data: &[u8]) -> Result<&[u8], ErreurEtat> {
    if data.len() < ENTETE || &data[..4] != MAGIE {
        return Err(ErreurEtat::Format);
    }
    if data[4] != VERSION {
        return Err(ErreurEtat::Version(data[4]));
    }
    let mot = |i: usize| u64::from_le_bytes(data[i..i + 8].try_into().unwrap_or_default());
    if mot(5) != rom {
        return Err(ErreurEtat::AutreJeu);
    }
    if mot(13) != empreinte(&data[ENTETE..]) {
        return Err(ErreurEtat::Corrompu);
    }
    Ok(&data[ENTETE..])
}

/// Flux d'octets lu ou ecrit par le meme parcours.
pub struct Flux<'a> {
    sortie: Vec<u8>,
    entree: Option<&'a [u8]>,
    manque: bool,
}

impl<'a> Flux<'a> {
    pub fn ecriture() -> Self {
        Flux {
            sortie: Vec::new(),
            entree: None,
            manque: false,
        }
    }

    pub fn lecture(data: &'a [u8]) -> Self {
        Flux {
            sortie: Vec::new(),
            entree: Some(data),
            manque: false,
        }
    }

    pub fn en_lecture(&self) -> bool {
        self.entree.is_some()
    }

    pub fn finir(self) -> Vec<u8> {
        self.sortie
    }

    /// Lecture complete : rien n'a manque, rien ne reste.
    pub fn termine(&self) -> bool {
        !self.manque && self.entree.is_some_and(<[u8]>::is_empty)
    }

    fn restant(&self) -> usize {
        self.entree.map_or(0, <[u8]>::len)
    }

    pub fn octets(&mut self, b: &mut [u8]) {
        match self.entree {
            None => self.sortie.extend_from_slice(b),
            Some(e) if e.len() >= b.len() => {
                let (tete, reste) = e.split_at(b.len());
                b.copy_from_slice(tete);
                self.entree = Some(reste);
            }
            Some(_) => self.manque = true,
        }
    }
}

/// Valeur qui sait se sauvegarder et se relire.
pub trait Champ {
    fn etat(&mut self, f: &mut Flux);
}

macro_rules! nombres {
    ($($t:ty),*) => {$(
        impl Champ for $t {
            fn etat(&mut self, f: &mut Flux) {
                let mut b = self.to_le_bytes();
                f.octets(&mut b);
                *self = <$t>::from_le_bytes(b);
            }
        }
    )*};
}
nombres!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

impl Champ for usize {
    fn etat(&mut self, f: &mut Flux) {
        let mut v = *self as u64;
        v.etat(f);
        *self = v as usize;
    }
}

impl Champ for bool {
    fn etat(&mut self, f: &mut Flux) {
        let mut v = u8::from(*self);
        v.etat(f);
        *self = v != 0;
    }
}

impl<T: Champ, const N: usize> Champ for [T; N] {
    fn etat(&mut self, f: &mut Flux) {
        for v in self {
            v.etat(f);
        }
    }
}

impl<T: Champ + Default + Clone> Champ for Vec<T> {
    fn etat(&mut self, f: &mut Flux) {
        let mut n = self.len();
        n.etat(f);
        if f.en_lecture() {
            if n > f.restant() {
                f.manque = true;
                return;
            }
            self.resize(n, T::default());
        }
        for v in self {
            v.etat(f);
        }
    }
}

impl<T: Champ + Default> Champ for Option<T> {
    fn etat(&mut self, f: &mut Flux) {
        let mut present = self.is_some();
        present.etat(f);
        if !present {
            *self = None;
        } else {
            self.get_or_insert_with(T::default).etat(f);
        }
    }
}

impl<A: Champ, B: Champ> Champ for (A, B) {
    fn etat(&mut self, f: &mut Flux) {
        self.0.etat(f);
        self.1.etat(f);
    }
}

/// Parcourt une liste de references mutables.
#[macro_export]
macro_rules! etat_champs {
    ($f:ident; $($c:ident),* $(,)?) => {
        $($crate::etat::Champ::etat($c, $f);)*
    };
}

/// `Champ` pour une structure : champs sauvegardes, puis champs ignores (ROM, constantes).
#[macro_export]
macro_rules! etat_struct {
    ($t:ident { $($c:ident),* $(,)? } hors { $($h:ident),* $(,)? }) => {
        impl $crate::etat::Champ for $t {
            fn etat(&mut self, f: &mut $crate::etat::Flux) {
                let Self { $($c,)* $($h: _,)* } = self;
                $crate::etat_champs!(f; $($c),*);
            }
        }
    };
}

/// `Champ` pour une enumeration a donnees numeriques : etiquette puis valeurs.
#[macro_export]
macro_rules! etat_enum {
    ($t:ident, $defaut:expr, { $($n:literal => $v:ident $(($($a:ident),*))? $({$($b:ident),*})?),* $(,)? }) => {
        impl $crate::etat::Champ for $t {
            fn etat(&mut self, f: &mut $crate::etat::Flux) {
                let mut n: u8 = match self {
                    $($t::$v { .. } => $n,)*
                };
                $crate::etat::Champ::etat(&mut n, f);
                if f.en_lecture() {
                    *self = match n {
                        $($n => {
                            $($(let mut $a = Default::default(); $crate::etat::Champ::etat(&mut $a, f);)*)?
                            $($(let mut $b = Default::default(); $crate::etat::Champ::etat(&mut $b, f);)*)?
                            $t::$v $(($($a),*))? $({$($b),*})?
                        })*
                        _ => $defaut,
                    };
                } else {
                    match self {
                        $($t::$v $(($($a),*))? $({$($b),*})? => {
                            $($($crate::etat::Champ::etat($a, f);)*)?
                            $($($crate::etat::Champ::etat($b, f);)*)?
                        })*
                    }
                }
            }
        }
    };
}
