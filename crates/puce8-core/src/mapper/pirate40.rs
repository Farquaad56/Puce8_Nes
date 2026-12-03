//! Mapper 40 : conversion pirate de SMB2 (J) sur cartouche, compteur d'IRQ de 4096 cycles.
// wiki: INES_Mapper_040

use crate::cartridge::Cartridge;
use crate::mapper::{lire_banque, ChrMemory, Mapper, Mirroring};

const DUREE_IRQ: u16 = 4096;

/// $6000 = banque 6, $8000 = 4, $A000 = 5, $C000 = commutable, $E000 = 7.
pub struct Pirate40 {
    prg_rom: Vec<u8>,
    chr: ChrMemory,
    banque_c000: u8,
    compteur: u16,
    actif: bool,
    irq: bool,
    mirroring: Mirroring,
}

impl Pirate40 {
    pub fn new(cart: Cartridge) -> Self {
        Pirate40 {
            chr: ChrMemory::from_cart(&cart),
            banque_c000: 0,
            compteur: 0,
            actif: false,
            irq: false,
            mirroring: cart.mirroring,
            prg_rom: cart.prg_rom,
        }
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        let banque = match addr {
            0x6000..=0x7FFF => 6,
            0x8000..=0x9FFF => 4,
            0xA000..=0xBFFF => 5,
            0xC000..=0xDFFF => usize::from(self.banque_c000),
            0xE000..=0xFFFF => 7,
            _ => return None,
        };
        lire_banque(&self.prg_rom, 8192, banque, addr)
    }
}

impl Mapper for Pirate40 {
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
            0x8000..=0x9FFF => {
                self.actif = false;
                self.irq = false;
                self.compteur = 0;
            }
            0xA000..=0xBFFF => self.actif = true,
            0xE000..=0xFFFF => self.banque_c000 = value & 7,
            _ => {}
        }
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr.read(usize::from(addr))
    }

    fn ppu_write(&mut self, addr: u16, value: u8) {
        self.chr.write(usize::from(addr), value);
    }

    fn ppu_peek(&self, addr: u16) -> u8 {
        self.chr.read(usize::from(addr))
    }

    fn mirroring(&self) -> Mirroring {
        self.mirroring
    }

    fn cpu_cycle(&mut self) {
        if self.actif {
            self.compteur += 1;
            if self.compteur == DUREE_IRQ {
                self.irq = true;
                self.actif = false;
            }
        }
    }

    fn irq_pending(&self) -> bool {
        self.irq
    }
}

crate::etat_struct!(Pirate40 { chr, banque_c000, compteur, actif, irq, mirroring } hors { prg_rom });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    #[test]
    fn banques_fixes_et_commutable() {
        let mut m = Pirate40::new(cart(40, 8, 8));
        m.cpu_write(0xE000, 2);
        let vues = [0x6000, 0x8000, 0xA000, 0xC000, 0xE000].map(|a| m.cpu_read(a));
        assert_eq!(vues, [6, 4, 5, 2, 7].map(Some));
    }

    #[test]
    fn irq_apres_4096_cycles_et_acquittement() {
        let mut m = Pirate40::new(cart(40, 8, 8));
        m.cpu_write(0xA000, 0);
        for _ in 0..4095 {
            m.cpu_cycle();
        }
        assert!(!m.irq_pending());
        m.cpu_cycle();
        assert!(m.irq_pending());
        m.cpu_write(0x8000, 0);
        assert!(!m.irq_pending());
    }
}
