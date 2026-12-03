//! Action 53 (mapper 28) : multi-jeux homebrew, banque externe + banque interne, CHR-RAM de 32 Ko.
// wiki: Action_53 ; wiki: INES_Mapper_028

use crate::cartridge::Cartridge;
use crate::mapper::{lire_banque, ChrMemory, Mapper, Mirroring};

/// Cartouche Action 53.
pub struct Action53 {
    prg_rom: Vec<u8>,
    chr: ChrMemory,
    /// Registre vise : $00, $01, $80 ou $81.
    selection: u8,
    chr_bank: u8,
    interne: u8,
    mode: u8,
    externe: u8,
}

impl Action53 {
    pub fn new(mut cart: Cartridge) -> Self {
        if cart.chr_rom.is_empty() {
            cart.chr_ram_size = cart.chr_ram_size.max(32 * 1024);
        }
        let mirroring = if cart.mirroring == Mirroring::Horizontal {
            3
        } else {
            2
        };
        Action53 {
            chr: ChrMemory::from_cart(&cart),
            selection: 0,
            chr_bank: 0,
            interne: 0,
            // $C000 fixe sur la derniere banque a la mise sous tension.
            mode: 0x0C | mirroring,
            externe: 0xFF,
            prg_rom: cart.prg_rom,
        }
    }

    /// Banque de 16 Ko vue a `addr` ($8000-$FFFF).
    fn banque(&self, addr: u16) -> usize {
        let a14 = usize::from((addr >> 14) & 1);
        let externe = usize::from(self.externe) << 1;
        let interne = usize::from(self.interne & 0x0F);
        let prg_mode = (self.mode >> 2) & 3;
        let courante = if prg_mode & 2 == 0 {
            (interne << 1) | a14 // 32 Ko
        } else if usize::from(prg_mode & 1) == a14 {
            return (externe & !1) | a14; // moitie fixe
        } else {
            interne
        };
        let masque = (2usize << ((self.mode >> 4) & 3)) - 1;
        (externe & !masque) | (courante & masque)
    }

    /// Ecrans uniques : le bit 4 des registres $00 / $01 choisit la page.
    fn page_unique(&mut self, v: u8) {
        if self.mode & 2 == 0 {
            self.mode = (self.mode & !1) | ((v >> 4) & 1);
        }
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        if addr < 0x8000 {
            return None;
        }
        lire_banque(&self.prg_rom, 16384, self.banque(addr), addr)
    }

    fn chr_offset(&self, addr: u16) -> usize {
        usize::from(self.chr_bank & 3) * 8192 + usize::from(addr & 0x1FFF)
    }
}

impl Mapper for Action53 {
    fn etat(&mut self, f: &mut crate::etat::Flux) {
        crate::etat::Champ::etat(self, f)
    }
    fn cpu_read(&mut self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_peek(&self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_write(&mut self, addr: u16, v: u8) {
        if (0x5000..=0x5FFF).contains(&addr) {
            self.selection = v & 0x81;
        } else if addr >= 0x8000 {
            match self.selection {
                0x00 => {
                    self.chr_bank = v;
                    self.page_unique(v);
                }
                0x01 => {
                    self.interne = v;
                    self.page_unique(v);
                }
                0x80 => self.mode = v,
                _ => self.externe = v,
            }
        }
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr.read(self.chr_offset(addr))
    }

    fn ppu_write(&mut self, addr: u16, value: u8) {
        let o = self.chr_offset(addr);
        self.chr.write(o, value);
    }

    fn ppu_peek(&self, addr: u16) -> u8 {
        self.chr.read(self.chr_offset(addr))
    }

    fn mirroring(&self) -> Mirroring {
        match self.mode & 3 {
            0 => Mirroring::SingleScreenLower,
            1 => Mirroring::SingleScreenUpper,
            2 => Mirroring::Vertical,
            _ => Mirroring::Horizontal,
        }
    }
}

crate::etat_struct!(Action53 { chr, selection, chr_bank, interne, mode, externe } hors { prg_rom });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    fn regle(m: &mut Action53, reg: u8, v: u8) {
        m.cpu_write(0x5000, reg);
        m.cpu_write(0x8000, v);
    }

    #[test]
    fn mise_sous_tension_derniere_banque_en_c000() {
        let mut m = Action53::new(cart(28, 64, 0)); // 32 banques de 16 Ko
        assert_eq!(m.cpu_read(0xC000), Some(62));
    }

    #[test]
    fn modes_prg() {
        let mut m = Action53::new(cart(28, 64, 0));
        regle(&mut m, 0x81, 2); // banque externe : 16 Ko n. 4
        regle(&mut m, 0x80, 0x1C); // 64 Ko, $C000 fixe
        regle(&mut m, 0x01, 2);
        assert_eq!(m.cpu_read(0x8000), Some(12)); // banque 6
        assert_eq!(m.cpu_read(0xC000), Some(10)); // banque 5
        regle(&mut m, 0x80, 0x10); // 64 Ko, mode 32 Ko
        regle(&mut m, 0x01, 1);
        assert_eq!(m.cpu_read(0x8000), Some(12));
        assert_eq!(m.cpu_read(0xC000), Some(14));
    }

    #[test]
    fn ecran_unique_et_chr() {
        let mut m = Action53::new(cart(28, 4, 0));
        regle(&mut m, 0x80, 0x0C);
        regle(&mut m, 0x00, 0x11);
        assert_eq!(m.mirroring(), Mirroring::SingleScreenUpper);
        m.ppu_write(0, 7);
        regle(&mut m, 0x00, 0x00);
        assert_eq!(m.ppu_read(0), 0);
    }
}
