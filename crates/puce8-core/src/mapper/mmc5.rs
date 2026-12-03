//! MMC5 (mapper 5) : banques PRG / CHR, ExRAM, attributs etendus, IRQ de ligne, multiplieur.
// wiki: MMC5
// SIMPLIFICATION: ni son d'extension, ni ecran partage ($5200-$5202).

use crate::cartridge::Cartridge;
use crate::mapper::{ChrMemory, Mapper, Mirroring};

const PRG_RAM_TAILLE: usize = 64 * 1024;

/// Cartouche ExROM.
pub struct Mmc5 {
    prg_rom: Vec<u8>,
    prg_ram: Vec<u8>,
    chr: ChrMemory,
    has_battery: bool,
    prg_mode: u8,
    chr_mode: u8,
    ram_protect: [u8; 2],
    ex_mode: u8,
    nt_carte: u8,
    remplissage_tuile: u8,
    remplissage_couleur: u8,
    /// $5113-$5117.
    prg_regs: [u8; 5],
    /// $5120-$512B (10 bits avec $5130).
    chr_regs: [u16; 12],
    chr_haut: u8,
    /// Dernier jeu CHR ecrit : false = $5120-$5127, true = $5128-$512B.
    dernier_jeu_fond: bool,
    exram: [u8; 1024],
    grands_sprites: bool,
    rendu: bool,
    phase_sprites: bool,
    /// Octet ExRAM de la tuile de fond en cours (mode attributs etendus).
    ex_tuile: u8,
    irq_cible: u8,
    irq_active: bool,
    irq_attente: bool,
    dans_image: bool,
    ligne: u8,
    facteurs: [u8; 2],
}

impl Mmc5 {
    pub fn new(cart: Cartridge) -> Self {
        Mmc5 {
            chr: ChrMemory::from_cart(&cart),
            prg_ram: vec![0; PRG_RAM_TAILLE],
            has_battery: cart.has_battery,
            prg_mode: 3,
            chr_mode: 3,
            ram_protect: [0; 2],
            ex_mode: 0,
            nt_carte: if cart.mirroring == Mirroring::Vertical {
                0x44
            } else {
                0x50
            },
            remplissage_tuile: 0,
            remplissage_couleur: 0,
            prg_regs: [0, 0xFF, 0xFF, 0xFF, 0xFF],
            chr_regs: [0; 12],
            chr_haut: 0,
            dernier_jeu_fond: false,
            exram: [0; 1024],
            grands_sprites: false,
            rendu: false,
            phase_sprites: false,
            ex_tuile: 0,
            irq_cible: 0,
            irq_active: false,
            irq_attente: false,
            dans_image: false,
            ligne: 0,
            facteurs: [0xFF; 2],
            prg_rom: cart.prg_rom,
        }
    }

    /// (en ROM, banque de 8 Ko) vue a `addr` ($6000-$FFFF).
    fn prg_banque(&self, addr: u16) -> (bool, usize) {
        if addr < 0x8000 {
            return (false, usize::from(self.prg_regs[0] & 7));
        }
        let fenetre = usize::from((addr - 0x8000) >> 13);
        // (registre, nombre de bits bas fournis par l'adresse)
        let (reg, bits) = match (self.prg_mode & 3, fenetre) {
            (0, _) => (4, 2),
            (1, 0 | 1) => (2, 1),
            (1, _) => (4, 1),
            (2, 0 | 1) => (2, 1),
            (2, 2) => (3, 0),
            (3, f) if f < 3 => (f + 1, 0),
            _ => (4, 0),
        };
        let v = self.prg_regs[reg];
        let masque = (1usize << bits) - 1;
        let banque = (usize::from(v & 0x7F) & !masque) | (fenetre & masque);
        let rom = reg == 4 || v & 0x80 != 0;
        (rom, if rom { banque } else { banque & 7 })
    }

    fn prg_offset(&self, addr: u16, banque: usize, longueur: usize) -> usize {
        (banque * 8192 + usize::from(addr & 0x1FFF)) % longueur.max(1)
    }

    fn ram_inscriptible(&self) -> bool {
        self.ram_protect == [2, 1]
    }

    /// Jeu CHR de fond ($5128-$512B) utilise ?
    fn jeu_fond(&self) -> bool {
        if !self.grands_sprites {
            false
        } else if self.rendu {
            !self.phase_sprites
        } else {
            self.dernier_jeu_fond
        }
    }

    fn chr_offset(&self, addr: u16) -> usize {
        let a = usize::from(addr & 0x1FFF);
        if self.ex_mode == 1 && self.rendu && !self.phase_sprites {
            let banque = usize::from(self.ex_tuile & 0x3F) | (usize::from(self.chr_haut) << 6);
            return banque * 4096 + (a & 0x0FFF);
        }
        let taille = 8192usize >> (self.chr_mode & 3);
        let reg = if self.jeu_fond() {
            // Le jeu de fond couvre 4 Ko, repete dans les deux moities (sauf en mode 8 Ko).
            8 + match self.chr_mode & 3 {
                0 | 1 => 3,
                2 => ((a >> 11) & 1) * 2 + 1,
                _ => (a >> 10) & 3,
            }
        } else {
            // Registre du dernier Ko de la fenetre contenant `a`.
            (a / taille) * (taille / 1024) + taille / 1024 - 1
        };
        usize::from(self.chr_regs[reg]) * taille + (a & (taille - 1))
    }

    fn nt_source(&self, addr: u16) -> u8 {
        (self.nt_carte >> (((addr >> 10) & 3) * 2)) & 3
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        let produit = u16::from(self.facteurs[0]) * u16::from(self.facteurs[1]);
        match addr {
            0x5204 => Some((u8::from(self.irq_attente) << 7) | (u8::from(self.dans_image) << 6)),
            0x5205 => Some(produit as u8),
            0x5206 => Some((produit >> 8) as u8),
            0x5C00..=0x5FFF if self.ex_mode >= 2 => Some(self.exram[usize::from(addr & 0x3FF)]),
            0x6000..=0xFFFF => {
                let (rom, banque) = self.prg_banque(addr);
                let mem = if rom { &self.prg_rom } else { &self.prg_ram };
                mem.get(self.prg_offset(addr, banque, mem.len())).copied()
            }
            _ => None,
        }
    }

    fn registre(&mut self, addr: u16, v: u8) {
        match addr {
            0x5100 => self.prg_mode = v & 3,
            0x5101 => self.chr_mode = v & 3,
            0x5102 => self.ram_protect[0] = v & 3,
            0x5103 => self.ram_protect[1] = v & 3,
            0x5104 => self.ex_mode = v & 3,
            0x5105 => self.nt_carte = v,
            0x5106 => self.remplissage_tuile = v,
            0x5107 => self.remplissage_couleur = v & 3,
            0x5113..=0x5117 => self.prg_regs[usize::from(addr - 0x5113)] = v,
            0x5120..=0x512B => {
                let i = usize::from(addr - 0x5120);
                self.chr_regs[i] = u16::from(v) | (u16::from(self.chr_haut) << 8);
                self.dernier_jeu_fond = i >= 8;
            }
            0x5130 => self.chr_haut = v & 3,
            0x5203 => self.irq_cible = v,
            0x5204 => self.irq_active = v & 0x80 != 0,
            0x5205 => self.facteurs[0] = v,
            0x5206 => self.facteurs[1] = v,
            0x5C00..=0x5FFF if self.ex_mode != 3 => {
                // Modes 0 et 1 : hors image, c'est 0 qui est ecrit.
                let v = if self.ex_mode == 2 || self.dans_image {
                    v
                } else {
                    0
                };
                self.exram[usize::from(addr & 0x3FF)] = v;
            }
            _ => {}
        }
    }
}

impl Mapper for Mmc5 {
    fn etat(&mut self, f: &mut crate::etat::Flux) {
        crate::etat::Champ::etat(self, f)
    }
    fn cpu_read(&mut self, addr: u16) -> Option<u8> {
        let v = self.read_at(addr);
        if addr == 0x5204 {
            self.irq_attente = false;
        }
        v
    }

    fn cpu_peek(&self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_write(&mut self, addr: u16, value: u8) {
        if addr < 0x6000 {
            self.registre(addr, value);
            return;
        }
        let (rom, banque) = self.prg_banque(addr);
        if !rom && self.ram_inscriptible() {
            let o = self.prg_offset(addr, banque, self.prg_ram.len());
            self.prg_ram[o] = value;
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
        Mirroring::Vertical // non utilise : voir nt_page
    }

    fn nt_page(&self, n: usize) -> Option<usize> {
        Some(usize::from((self.nt_carte >> (n * 2)) & 1))
    }

    fn nt_read(&mut self, addr: u16, ciram: u8) -> u8 {
        let off = usize::from(addr & 0x3FF);
        if self.ex_mode == 1 && self.rendu && !self.phase_sprites {
            if off < 0x3C0 {
                self.ex_tuile = self.exram[off];
            } else {
                return (self.ex_tuile >> 6) * 0x55;
            }
        }
        self.nt_peek(addr, ciram)
    }

    fn nt_peek(&self, addr: u16, ciram: u8) -> u8 {
        let off = usize::from(addr & 0x3FF);
        match self.nt_source(addr) {
            2 if self.ex_mode < 2 => self.exram[off],
            2 => 0,
            3 if off < 0x3C0 => self.remplissage_tuile,
            3 => self.remplissage_couleur * 0x55,
            _ => ciram,
        }
    }

    fn nt_write(&mut self, addr: u16, value: u8) -> bool {
        match self.nt_source(addr) {
            2 => {
                if self.ex_mode < 2 {
                    self.exram[usize::from(addr & 0x3FF)] = value;
                }
                true
            }
            3 => true,
            _ => false,
        }
    }

    fn ppu_phase(&mut self, sprites: bool) {
        self.phase_sprites = sprites;
    }

    fn ppu_scanline(&mut self, rendu: bool) {
        self.rendu = rendu;
        if !rendu {
            self.dans_image = false;
        } else if !self.dans_image {
            self.dans_image = true;
            self.ligne = 0;
            self.irq_attente = false;
        } else {
            self.ligne = self.ligne.wrapping_add(1);
            if self.ligne == self.irq_cible && self.irq_cible != 0 {
                self.irq_attente = true;
            }
        }
    }

    fn ppu_register_write(&mut self, reg: u16, value: u8) {
        match reg {
            0 => self.grands_sprites = value & 0x20 != 0,
            1 if value & 0x18 == 0 => {
                self.rendu = false;
                self.dans_image = false;
            }
            _ => {}
        }
    }

    fn irq_pending(&self) -> bool {
        self.irq_attente && self.irq_active
    }

    fn battery_ram(&self) -> Option<&[u8]> {
        self.has_battery.then_some(self.prg_ram.as_slice())
    }

    fn load_battery_ram(&mut self, data: &[u8]) {
        let n = data.len().min(self.prg_ram.len());
        self.prg_ram[..n].copy_from_slice(&data[..n]);
    }
}

crate::etat_struct!(Mmc5 { prg_ram, chr, prg_mode, chr_mode, ram_protect, ex_mode, nt_carte, remplissage_tuile, remplissage_couleur, prg_regs, chr_regs, chr_haut, dernier_jeu_fond, exram, grands_sprites, rendu, phase_sprites, ex_tuile, irq_cible, irq_active, irq_attente, dans_image, ligne, facteurs } hors { prg_rom, has_battery });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    fn m5() -> Mmc5 {
        Mmc5::new(cart(5, 16, 128))
    }

    #[test]
    fn prg_modes() {
        let mut m = m5();
        assert_eq!(m.cpu_read(0xE000), Some(15));
        for (r, v) in [
            (0x5114, 0x81),
            (0x5115, 0x82),
            (0x5116, 0x83),
            (0x5117, 0x87),
        ] {
            m.cpu_write(r, v);
        }
        let vues = |m: &mut Mmc5| [0x8000, 0xA000, 0xC000, 0xE000].map(|a| m.cpu_read(a));
        assert_eq!(vues(&mut m), [1, 2, 3, 7].map(Some));
        m.cpu_write(0x5100, 2);
        assert_eq!(vues(&mut m), [2, 3, 3, 7].map(Some));
        m.cpu_write(0x5100, 1);
        assert_eq!(vues(&mut m), [2, 3, 6, 7].map(Some));
        m.cpu_write(0x5100, 0);
        assert_eq!(vues(&mut m), [4, 5, 6, 7].map(Some));
    }

    #[test]
    fn prg_ram_protegee() {
        let mut m = m5();
        m.cpu_write(0x6000, 9);
        assert_eq!(m.cpu_read(0x6000), Some(0));
        m.cpu_write(0x5102, 2);
        m.cpu_write(0x5103, 1);
        m.cpu_write(0x6000, 9);
        m.cpu_write(0x5114, 0); // RAM banque 0 en $8000
        assert_eq!(m.cpu_read(0x8000), Some(9));
    }

    #[test]
    fn chr_1k_et_jeu_de_fond() {
        let mut m = m5();
        m.cpu_write(0x5120, 10);
        m.cpu_write(0x5128, 20);
        assert_eq!(m.ppu_read(0x0000), 10);
        m.ppu_register_write(0, 0x20);
        m.ppu_scanline(true);
        assert_eq!(m.ppu_read(0x0000), 20);
        assert_eq!(m.ppu_read(0x1000), 20);
        m.ppu_phase(true);
        assert_eq!(m.ppu_read(0x0000), 10);
        m.cpu_write(0x5101, 0);
        m.cpu_write(0x5127, 2);
        assert_eq!(m.ppu_read(0x0400), 17); // banque de 8 Ko 2
    }

    #[test]
    fn nametables_remplissage_et_exram() {
        let mut m = m5();
        m.cpu_write(0x5105, 0xE4); // pages 0, 1, ExRAM, remplissage
        m.cpu_write(0x5106, 0x42);
        m.cpu_write(0x5107, 2);
        assert_eq!(m.nt_page(1), Some(1));
        assert!(m.nt_write(0x2805, 7));
        assert_eq!(m.nt_read(0x2805, 0), 7);
        assert_eq!(m.nt_read(0x2C00, 0), 0x42);
        assert_eq!(m.nt_read(0x2FC0, 0), 0xAA);
        assert!(!m.nt_write(0x2000, 1));
    }

    #[test]
    fn irq_de_ligne_et_multiplieur() {
        let mut m = m5();
        m.cpu_write(0x5203, 3);
        m.cpu_write(0x5204, 0x80);
        for _ in 0..3 {
            m.ppu_scanline(true);
        }
        assert!(!m.irq_pending());
        m.ppu_scanline(true);
        assert!(m.irq_pending());
        assert_eq!(m.cpu_read(0x5204), Some(0xC0));
        assert!(!m.irq_pending());
        m.cpu_write(0x5205, 200);
        m.cpu_write(0x5206, 3);
        assert_eq!(m.cpu_read(0x5205), Some(88));
        assert_eq!(m.cpu_read(0x5206), Some(2));
    }
}
