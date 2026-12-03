//! Sunsoft FME-7 (mapper 69) : banques 8 Ko / 1 Ko, compteur d'IRQ en cycles CPU.
// wiki: Sunsoft_FME-7
// SIMPLIFICATION: le son de la variante 5B n'est pas emule.

use crate::cartridge::Cartridge;
use crate::mapper::{lire_banque, ChrMemory, Mapper, Mirroring};

/// Cartouche FME-7.
pub struct Fme7 {
    prg_rom: Vec<u8>,
    prg_ram: Vec<u8>,
    chr: ChrMemory,
    commande: u8,
    chr_regs: [u8; 8],
    /// Registres 8 a $B : $6000, $8000, $A000, $C000.
    prg: [u8; 4],
    mirroring: Mirroring,
    has_battery: bool,
    irq_active: bool,
    compteur_actif: bool,
    compteur: u16,
    irq: bool,
}

impl Fme7 {
    pub fn new(cart: Cartridge) -> Self {
        Fme7 {
            chr: ChrMemory::from_cart(&cart),
            prg_ram: vec![0; cart.prg_ram_size.max(8 * 1024)],
            commande: 0,
            chr_regs: [0; 8],
            prg: [0; 4],
            mirroring: cart.mirroring,
            has_battery: cart.has_battery,
            irq_active: false,
            compteur_actif: false,
            compteur: 0,
            irq: false,
            prg_rom: cart.prg_rom,
        }
    }

    fn ram_offset(&self, addr: u16) -> usize {
        (usize::from(self.prg[0] & 0x3F) * 8192 + usize::from(addr & 0x1FFF)) % self.prg_ram.len()
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        let n = (self.prg_rom.len() / 8192).max(1);
        let banque = match addr {
            // Bit 6 : RAM choisie ; bit 7 : RAM active (sinon open bus).
            0x6000..=0x7FFF if self.prg[0] & 0x40 != 0 => {
                return (self.prg[0] & 0x80 != 0).then(|| self.prg_ram[self.ram_offset(addr)]);
            }
            0x6000..=0x7FFF => usize::from(self.prg[0] & 0x3F),
            0x8000..=0xDFFF => usize::from(self.prg[usize::from((addr - 0x8000) >> 13) + 1] & 0x3F),
            0xE000..=0xFFFF => n - 1,
            _ => return None,
        };
        lire_banque(&self.prg_rom, 8192, banque, addr)
    }

    fn parametre(&mut self, v: u8) {
        match self.commande {
            0..=7 => self.chr_regs[usize::from(self.commande)] = v,
            8..=0xB => self.prg[usize::from(self.commande - 8)] = v,
            0xC => {
                self.mirroring = match v & 3 {
                    0 => Mirroring::Vertical,
                    1 => Mirroring::Horizontal,
                    2 => Mirroring::SingleScreenLower,
                    _ => Mirroring::SingleScreenUpper,
                };
            }
            0xD => {
                self.irq_active = v & 0x01 != 0;
                self.compteur_actif = v & 0x80 != 0;
                self.irq = false;
            }
            0xE => self.compteur = (self.compteur & 0xFF00) | u16::from(v),
            _ => self.compteur = (self.compteur & 0x00FF) | (u16::from(v) << 8),
        }
    }

    fn chr_offset(&self, addr: u16) -> usize {
        usize::from(self.chr_regs[usize::from((addr >> 10) & 7)]) * 1024 + usize::from(addr & 0x3FF)
    }
}

impl Mapper for Fme7 {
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
        match addr {
            0x6000..=0x7FFF if self.prg[0] & 0xC0 == 0xC0 => {
                let o = self.ram_offset(addr);
                self.prg_ram[o] = value;
            }
            0x8000..=0x9FFF => self.commande = value & 0x0F,
            0xA000..=0xBFFF => self.parametre(value),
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

    fn cpu_cycle(&mut self) {
        if self.compteur_actif {
            self.compteur = self.compteur.wrapping_sub(1);
            if self.compteur == 0xFFFF && self.irq_active {
                self.irq = true;
            }
        }
    }

    fn irq_pending(&self) -> bool {
        self.irq
    }

    fn battery_ram(&self) -> Option<&[u8]> {
        self.has_battery.then_some(self.prg_ram.as_slice())
    }

    fn load_battery_ram(&mut self, data: &[u8]) {
        let n = data.len().min(self.prg_ram.len());
        self.prg_ram[..n].copy_from_slice(&data[..n]);
    }
}

crate::etat_struct!(Fme7 { prg_ram, chr, commande, chr_regs, prg, mirroring, irq_active, compteur_actif, compteur, irq } hors { prg_rom, has_battery });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    fn regle(m: &mut Fme7, commande: u8, v: u8) {
        m.cpu_write(0x8000, commande);
        m.cpu_write(0xA000, v);
    }

    #[test]
    fn banques() {
        let mut m = Fme7::new(cart(69, 16, 64));
        for (c, v) in [(8, 1), (9, 2), (0xA, 3), (0xB, 4), (5, 40)] {
            regle(&mut m, c, v);
        }
        let vues = [0x6000, 0x8000, 0xA000, 0xC000, 0xE000].map(|a| m.cpu_read(a));
        assert_eq!(vues, [1, 2, 3, 4, 15].map(Some));
        assert_eq!(m.ppu_read(0x1400), 40);
        regle(&mut m, 8, 0xC0);
        m.cpu_write(0x6001, 0x5A);
        assert_eq!(m.cpu_read(0x6001), Some(0x5A));
        regle(&mut m, 8, 0x40);
        assert_eq!(m.cpu_read(0x6001), None);
    }

    #[test]
    fn irq_au_passage_sous_zero() {
        let mut m = Fme7::new(cart(69, 16, 64));
        regle(&mut m, 0xE, 2);
        regle(&mut m, 0xD, 0x81);
        m.cpu_cycle();
        m.cpu_cycle();
        assert!(!m.irq_pending());
        m.cpu_cycle();
        assert!(m.irq_pending());
        regle(&mut m, 0xD, 0);
        assert!(!m.irq_pending());
    }
}
