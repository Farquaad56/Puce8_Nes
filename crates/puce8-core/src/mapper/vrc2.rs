//! VRC2a (mapper 22) : PRG 8 Ko, CHR 1 Ko ; lignes A0 / A1 croisees, bit 0 des banques CHR ignore.
// wiki: VRC2_and_VRC4 ; wiki: INES_Mapper_022

use crate::cartridge::Cartridge;
use crate::mapper::{lire_banque, ChrMemory, Mapper, Mirroring};

/// Cartouche VRC2a.
pub struct Vrc2a {
    prg_rom: Vec<u8>,
    chr: ChrMemory,
    prg: [u8; 2],
    chr_regs: [u8; 8],
    mirroring: Mirroring,
}

impl Vrc2a {
    pub fn new(cart: Cartridge) -> Self {
        Vrc2a {
            chr: ChrMemory::from_cart(&cart),
            prg: [0; 2],
            chr_regs: [0; 8],
            mirroring: cart.mirroring,
            prg_rom: cart.prg_rom,
        }
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        let n = (self.prg_rom.len() / 8192).max(2);
        let banque = match addr {
            0x8000..=0x9FFF => usize::from(self.prg[0]),
            0xA000..=0xBFFF => usize::from(self.prg[1]),
            0xC000..=0xDFFF => n - 2,
            0xE000..=0xFFFF => n - 1,
            _ => return None,
        };
        lire_banque(&self.prg_rom, 8192, banque, addr)
    }

    fn chr_offset(&self, addr: u16) -> usize {
        let r = self.chr_regs[usize::from((addr >> 10) & 7)];
        usize::from(r >> 1) * 1024 + usize::from(addr & 0x03FF)
    }
}

impl Mapper for Vrc2a {
    fn etat(&mut self, f: &mut crate::etat::Flux) {
        crate::etat::Champ::etat(self, f)
    }
    fn cpu_read(&mut self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_peek(&self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_write(&mut self, addr: u16, value: u8) {
        // Numero de registre vu par la puce : A1 du CPU = bit 0, A0 = bit 1.
        let reg = usize::from(((addr >> 1) & 1) | ((addr & 1) << 1));
        match addr {
            0x8000..=0x8FFF => self.prg[0] = value & 0x1F,
            0x9000..=0x9FFF => {
                self.mirroring = if value & 1 == 0 {
                    Mirroring::Vertical
                } else {
                    Mirroring::Horizontal
                };
            }
            0xA000..=0xAFFF => self.prg[1] = value & 0x1F,
            0xB000..=0xEFFF => {
                let i = usize::from((addr >> 12) - 0xB) * 2 + reg / 2;
                let r = &mut self.chr_regs[i];
                *r = if reg & 1 == 0 {
                    (*r & 0xF0) | (value & 0x0F)
                } else {
                    (*r & 0x0F) | (value << 4)
                };
            }
            _ => {}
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
        self.mirroring
    }
}

crate::etat_struct!(Vrc2a { chr, prg, chr_regs, mirroring } hors { prg_rom });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    #[test]
    fn prg() {
        let mut m = Vrc2a::new(cart(22, 16, 128));
        m.cpu_write(0x8000, 3);
        m.cpu_write(0xA000, 4);
        let vues = [0x8000, 0xA000, 0xC000, 0xE000].map(|a| m.cpu_read(a));
        assert_eq!(vues, [3, 4, 14, 15].map(Some));
    }

    #[test]
    fn chr_lignes_croisees() {
        let mut m = Vrc2a::new(cart(22, 16, 128));
        // CHR 1 ($0400) : bas a $B001 (A0 = bit 1 de la puce), haut a $B003.
        m.cpu_write(0xB001, 0x04);
        m.cpu_write(0xB003, 0x01);
        assert_eq!(m.ppu_read(0x0400), 0x14 >> 1);
        // CHR 0 : haut a $B002.
        m.cpu_write(0xB000, 0x02);
        assert_eq!(m.ppu_read(0x0000), 1);
    }
}
