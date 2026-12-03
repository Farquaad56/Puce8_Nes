//! PPU minimale : geometrie 341 x `lines` (NTSC 262 / PAL 312), VBlank en (241, 1) (E13a), registres loopy (E15a).
//! E15b : memoire PPU (tables de motifs, CIRAM, palette) et $2007.
//! E16a : OAM ($2003/$2004).
//! E17a : courses VBlank a la lecture $2002 (suppression du drapeau ou de la NMI).
//! E18b : pipeline des fetchs de fond au point pres (latches NT/AT/motifs, inc/copy de v).
// wiki: PPU_scrolling ; wiki: PPU_masks_and_control

pub mod background;
pub mod open_bus;
pub mod palette;
mod peek;
pub mod registers;
mod render;
pub mod sprite_render;
pub mod sprites;

use crate::mapper::{Mapper, Mirroring};
use crate::region::Region;
use registers::Registers;

/// PPU : 341 points (0-340) x `lines` lignes par image (262 NTSC / 312 PAL).
pub struct Ppu {
    /// Ligne courante (0 a pre_render_line).
    pub line: u16,
    /// Point courant dans la ligne (0-340).
    pub point: u16,
    /// Image en cours ; 0 = pair. Le drapeau pair/impair bascule a chaque image.
    pub frame: u64,
    /// VBlank : 1 de (241, 1) a (pre_render_line, 1).
    pub vblank: bool,
    /// true si $2002 lu en (241, 0) : le drapeau VBlank ne sera pas mis a 1 cette image.
    pub suppress_vbl: bool,
    /// true si $2002 lu en (241, 1) ou (241, 2) : nmi_line() forcee a faux jusqu'a la fin du VBlank.
    pub nmi_suppressed: bool,
    /// true une seule fois par image, au moment ou VBlank passe a 1.
    pub frame_complete: bool,
    /// Registres $2000-$2007.
    pub regs: Registers,
    /// Buffer de lecture $2007 (lecture retardee d'un cycle).
    pub read_buffer: u8,
    /// CIRAM : 4 Ko de RAM des nametables (page choisie par le mirroring).
    pub ciram: [u8; 4096],
    /// Palette : 32 octets ($3F00-$3FFF), valeurs masquees a $3F.
    pub palette: [u8; 32],
    /// OAM : 256 octets de donnees d'objet (E16a).
    pub oam: [u8; 256],
    /// Evaluation des sprites de la ligne suivante (E20a).
    pub sprite_eval: sprites::SpriteEval,
    /// Drapeau d'overflow des sprites ($2002 bit 5), remis a 0 en (pre_render_line, 1) (E20b2).
    pub sprite_overflow: bool,
    /// Latch du numero de tuile charge en phase 1 (E18b) ; alimente les adresses motif.
    pub nt_latch: u8,
    /// Latch des attributs (2 bits) charges en phase 3 (E18b).
    pub at_latch: u8,
    /// Latch du motif bas charge en phase 5 (E18b) ; les registres a decalage viennent en E18c.
    pub pat_lo_latch: u8,
    /// Latch du motif haut charge en phase 7 (E18b).
    pub pat_hi_latch: u8,
    /// Registres a decalage du fond (E18c2/E18c3).
    pub bg: background::BgShifters,
    /// Image 256 x 240 : index palette (bits 0-5) + emphase (bits 6-8) (E18c3).
    pub framebuffer: Vec<u16>,
    /// Sprites de la ligne a afficher, charges aux points 257-320 de la ligne precedente (E21a2).
    pub sprite_line: sprite_render::SpriteLine,
    /// Sprite 0 hit ($2002 bit 6), remis a 0 en (pre_render_line, 1) (E21c1).
    pub sprite0_hit: bool,
    /// Open bus PPU avec decroissance (E22a2).
    pub open_bus: open_bus::DecayLatch,
    /// E29a4 : apres un reset, $2000/$2001/$2005/$2006 ignores jusqu'a la fin du 1er VBlank.
    pub reset_ignore: bool,
    /// Ligne pre-render (la derniere de l'image) : 261 NTSC, 311 PAL.
    pub pre_render_line: u16,
    /// Nombre de lignes par image : 262 NTSC, 312 PAL.
    pub lines: u16,
    /// Saut du point impair a la fin d'une image impaire (NTSC uniquement).
    pub odd_skip: bool,
    /// Rendu actif apres chacun des 3 derniers points : le pipeline du fond et le saut
    /// du point impair voient une ecriture de $2001 avec retard.
    rendu_retarde: [bool; 3],
    /// Compteur d'adresse de l'OAM secondaire pendant les fetchs de sprites (0-31).
    oam2_adresse: u8,
    /// L'OAM secondaire a deborde : son adresse ne peut plus avancer.
    oam2_debordee: bool,
    /// Rendu actif au point precedent, tel que vu par l'OAM.
    oam_rendu: bool,
    /// Corruption de l'OAM en attente : ligne de 8 octets qui sera ecrasee par la ligne 0.
    oam_corruption: Option<u8>,
    /// Octets (Y, tuile, attribut) lus pour le sprite en cours de fetch.
    sprite_lu: [u8; 3],
    /// Seconde ecriture de $2006 pendant le rendu : (points restants, nouvelle valeur de v).
    v_differe: Option<(u8, u16)>,
    /// Lecture $2007 pendant le rendu : points restants de sa machine d'etat (5 a la lecture ;
    /// a 1 le tampon est rempli ; a 0 l'adressage tombe sur un fetch de plan bas).
    ale_2007: Option<u8>,
    /// Ecriture $2007 en cours : (points restants, octet). La memoire est ecrite 6 points apres
    /// l'acces CPU et v avance au point suivant.
    ecriture_2007: Option<(u8, u8)>,
    /// Dernier octet d'attribut lu sur le bus PPU.
    octet_at: u8,
    /// Dernier octet lu par un fetch de rendu (fond ou sprites).
    octet_bus: u8,
}

impl Default for Ppu {
    fn default() -> Self {
        Self::new()
    }
}

impl Ppu {
    /// Mise sous tension : (0, 0), image 0 (pair), region NTSC par defaut.
    pub fn new() -> Self {
        Self::with_region(Region::Ntsc)
    }

    /// Mise sous tension dans la region donnee : (0, 0), image 0 (pair).
    pub fn with_region(region: Region) -> Self {
        Ppu {
            line: 0,
            point: 0,
            frame: 0,
            vblank: false,
            suppress_vbl: false,
            nmi_suppressed: false,
            frame_complete: false,
            regs: Registers::new(),
            read_buffer: 0,
            ciram: [0; 4096],
            palette: [0; 32],
            oam: [0; 256],
            sprite_eval: sprites::SpriteEval::new(),
            sprite_overflow: false,
            nt_latch: 0,
            at_latch: 0,
            pat_lo_latch: 0,
            pat_hi_latch: 0,
            bg: background::BgShifters::default(),
            framebuffer: vec![0; 256 * 240],
            sprite_line: sprite_render::SpriteLine::default(),
            sprite0_hit: false,
            open_bus: open_bus::DecayLatch::default(),
            reset_ignore: false,
            pre_render_line: region.pre_render_line() as u16,
            lines: region.scanlines() as u16,
            odd_skip: region.odd_frame_skip(),
            rendu_retarde: [false; 3],
            oam2_adresse: 0,
            oam2_debordee: false,
            oam_rendu: false,
            oam_corruption: None,
            sprite_lu: [0xFF; 3],
            v_differe: None,
            ale_2007: None,
            ecriture_2007: None,
            octet_at: 0,
            octet_bus: 0,
        }
    }

    /// Avance d'un point. Apres la ligne pre-render : retour a la ligne 0 et `frame += 1`.
    pub fn tick(&mut self, mapper: &mut dyn Mapper) {
        let (line, point) = (self.line, self.point);
        // Image impaire avec rendu actif (NTSC only) : on saute de (pre_render_line, 339) a (0, 0).
        let fin_image = line == self.pre_render_line
            && (point == 340 || (self.odd_skip && self.fin_image_impaire()));
        if fin_image {
            self.line = 0;
            self.point = 0;
            self.frame += 1;
        } else if point == 340 {
            self.line += 1;
            self.point = 0;
        } else {
            self.point += 1;
        }
        match (self.line, self.point) {
            (241, 1) => {
                self.frame_complete = true; // frontiere d'image : toujours posee
                if !self.suppress_vbl {
                    self.vblank = true; // VBlank = 1 en (241, 1), sauf si $2002 lu en (241, 0)
                }
            }
            (_, 1) if self.line == self.pre_render_line => {
                self.vblank = false; // VBlank = 0 en (pre_render_line, 1)
                self.suppress_vbl = false; // suppression limitee a l'image courante
                self.nmi_suppressed = false; // fin du VBlank : nmi_line() redevient normale
                self.sprite_overflow = false; // E20b2 : overflow remis a 0
                self.sprite0_hit = false; // E21c1 : sprite 0 hit remis a 0
                self.reset_ignore = false; // E29a4 : fin du 1er VBlank apres un reset
            }
            _ => {}
        }
        self.appliquer_v_differe(mapper);
        self.avancer_ecriture_2007(mapper); // avant le pixel : il voit la palette et v a jour
        self.ale_2007 = match self.ale_2007 {
            Some(n) if n > 0 => Some(n - 1),
            _ => None,
        };
        self.render_dot(); // E18c3 : decalage/rechargement puis pixel
        if self.point == 4 {
            mapper.ppu_scanline(self.line <= 239 && self.regs.mask & 0x18 != 0);
        }
        self.bg_fetch(mapper); // E18b : fetchs de fond du point courant (si rendu actif)
        self.sprite_eval_dot(); // E20a2 : evaluation des sprites (ligne suivante)
        self.oam2_dot(); // adresse de l'OAM secondaire
        self.sprite_fetch_dot(mapper); // E21a2 : fetchs des sprites (points 257-320)
        self.copie_horizontale(); // apres la lecture NT du point 257, faite avec l'ancien v
        if self.ale_2007 == Some(1) {
            // 4 points apres la lecture CPU : etat "Read" de la machine d'etat de $2007
            self.fin_lecture_2007(mapper);
        }
        self.rendu_retarde = [
            self.regs.mask & 0x18 != 0,
            self.rendu_retarde[0],
            self.rendu_retarde[1],
        ];
    }

    /// Fetchs de fond au point pres (E18b) : declenches si le rendu est actif
    /// (`mask & 0x18 != 0`, vu 3 points plus tard) sur les lignes visibles (0-239) et pre-render.
    fn bg_fetch(&mut self, mapper: &mut dyn Mapper) {
        if !self.rendu_retarde[2] || !(self.line <= 239 || self.line == self.pre_render_line) {
            return; // rendu inactive ou ligne inactive -> aucun acces memoire PPU
        }
        let line = self.line;
        let dot = self.point;
        let v = self.regs.v;
        if dot == 1 || dot == 321 {
            mapper.ppu_phase(false);
        }
        match dot {
            // Fenetres de fetchs : points 1-256 et 321-336 (prechargement des tuiles suivantes).
            1..=256 | 321..=336 => {
                if dot == 256 {
                    // Fin de ligne : coarse X (visible au point 257) puis fine Y (+ coarse Y).
                    self.regs.v = background::inc_y(background::inc_coarse_x(v));
                } else {
                    match dot % 8 {
                        0 => self.regs.v = background::inc_coarse_x(v),
                        1 => self.nt_latch = self.read_bg(0x2000 | (v & 0x0FFF), mapper),
                        3 => {
                            let at_addr =
                                0x23C0 | (v & 0x0C00) | ((v >> 4) & 0x38) | ((v >> 2) & 7);
                            let raw = self.read_bg(at_addr, mapper);
                            self.octet_at = raw;
                            self.at_latch = (raw >> (((v >> 4) & 4) | (v & 2))) & 3;
                        }
                        5 => {
                            let bg_base = if self.regs.ctrl & 0x10 != 0 {
                                0x1000
                            } else {
                                0
                            };
                            let fine_y = (v >> 12) & 7;
                            let mut addr = bg_base + u16::from(self.nt_latch) * 16 + fine_y;
                            if self.ale_2007 == Some(0) {
                                // ALE et lecture en meme temps : le verrou d'adresse garde
                                // l'octet de donnees precedent a la place de l'octet bas.
                                addr = (addr & 0x3F00) | u16::from(self.octet_at);
                            }
                            self.pat_lo_latch = self.read_bg(addr, mapper);
                        }
                        7 => {
                            let bg_base = if self.regs.ctrl & 0x10 != 0 {
                                0x1000
                            } else {
                                0
                            };
                            let fine_y = (v >> 12) & 7;
                            let addr = bg_base + u16::from(self.nt_latch) * 16 + fine_y + 8;
                            self.pat_hi_latch = self.read_bg(addr, mapper);
                        }
                        _ => {} // phases 2 et 4 : aucun acces memoire
                    }
                }
            }
            280..=304 if line == self.pre_render_line => {
                self.regs.v = background::copy_y(v, self.regs.t); // pre-render : defilement vertical
            }
            337 | 339 => {
                let _ = self.read_bg(0x2000 | (v & 0x0FFF), mapper); // lecture NT factice
            }
            _ => {}
        }
    }

    /// Point 257 : copie des bits horizontaux de t dans v.
    fn copie_horizontale(&mut self) {
        let rendu =
            self.rendu_retarde[2] && (self.line <= 239 || self.line == self.pre_render_line);
        if rendu && self.point == 257 {
            self.regs.v = background::copy_x(self.regs.v, self.regs.t);
        }
    }

    /// Fin d'une lecture $2007 faite pendant le rendu : le tampon recoit l'octet que les
    /// fetchs de rendu viennent de lire, puis v avance.
    fn fin_lecture_2007(&mut self, mapper: &mut dyn Mapper) {
        self.read_buffer = self.octet_bus;
        self.incr_v_2007(); // E22b1 : double increment pendant le rendu
        mapper.notify_ppu_address(self.regs.v);
    }

    /// Un point de l'ecriture $2007 en cours.
    fn avancer_ecriture_2007(&mut self, mapper: &mut dyn Mapper) {
        match self.ecriture_2007 {
            Some((reste, octet)) if reste > 1 => {
                if reste == 2 {
                    self.ppu_write(self.regs.v & 0x3FFF, octet, mapper);
                }
                self.ecriture_2007 = Some((reste - 1, octet));
            }
            Some(_) => {
                self.ecriture_2007 = None;
                self.incr_v_2007(); // E22b1 : double increment pendant le rendu
                mapper.notify_ppu_address(self.regs.v);
            }
            None => {}
        }
    }

    /// Fait aboutir tout de suite une seconde ecriture $2006 en attente.
    fn finir_v_differe(&mut self, mapper: &mut dyn Mapper) {
        if let Some((_, v)) = self.v_differe.take() {
            self.regs.v = v;
            mapper.notify_ppu_address(v);
        }
    }

    /// Termine tout de suite l'ecriture $2007 en cours (nouvel acces CPU trop rapproche).
    fn finir_ecriture_2007(&mut self, mapper: &mut dyn Mapper) {
        while self.ecriture_2007.is_some() {
            self.avancer_ecriture_2007(mapper);
        }
    }

    /// Lecture memoire PPU pour un fetch de fond + notification du mapper (E18b).
    fn read_bg(&mut self, addr: u16, mapper: &mut dyn Mapper) -> u8 {
        let value = self.ppu_read(addr, mapper);
        mapper.notify_ppu_address(addr);
        self.octet_bus = value;
        value
    }

    /// Fait aboutir la seconde ecriture de $2006 faite pendant le rendu. Si v change entre
    /// l'adressage et la lecture d'un octet de nametable, la lecture se fait a une adresse
    /// hybride : partie haute tiree du nouveau v, octet bas garde par le verrou d'adresse.
    fn appliquer_v_differe(&mut self, mapper: &mut dyn Mapper) {
        let Some((reste, v)) = self.v_differe else {
            return;
        };
        if reste > 1 {
            self.v_differe = Some((reste - 1, v));
            return;
        }
        self.v_differe = None;
        let ancien = self.regs.v;
        self.regs.v = v;
        mapper.notify_ppu_address(v);
        let dans_un_fetch = matches!(self.point, 1..=256 | 321..=336);
        if self.oam_busy() && dans_un_fetch && self.point % 8 == 2 {
            let adresse = 0x2000 | (v & 0x0F00) | (ancien & 0x00FF);
            self.nt_latch = self.read_bg(adresse, mapper);
        }
    }

    /// Image impaire avec rendu actif 2 points plus tot.
    fn fin_image_impaire(&self) -> bool {
        self.point == 339 && self.frame % 2 == 1 && self.rendu_retarde[1]
    }

    /// Lecture memoire PPU (E15b) : tables de motifs, CIRAM (mirroring), palette.
    fn ppu_read(&mut self, addr: u16, mapper: &mut dyn Mapper) -> u8 {
        let a = addr & 0x3FFF;
        if a < 0x2000 {
            mapper.ppu_read(a)
        } else if a < 0x3F00 {
            // Nametable : $2000-$2EFF (+ miroir $3000-$3EFF), page choisie par le mirroring.
            let n = ((a >> 10) & 3) as usize;
            let octet = self.ciram[self.ciram_page(n, mapper) * 1024 + (a & 0x3FF) as usize];
            mapper.nt_read(a, octet)
        } else {
            // Palette : $3F10/$3F14/$3F18/$3F1C sont des miroirs de $3F00/$3F04/$3F08/$3F0C.
            self.palette[Self::palette_index(a)]
        }
    }

    /// Ecriture memoire PPU (E15b) : tables de motifs, CIRAM, palette ($3F).
    fn ppu_write(&mut self, addr: u16, value: u8, mapper: &mut dyn Mapper) {
        let a = addr & 0x3FFF;
        if a < 0x2000 {
            mapper.ppu_write(a, value);
        } else if a < 0x3F00 {
            if mapper.nt_write(a, value) {
                return;
            }
            let n = ((a >> 10) & 3) as usize;
            self.ciram[self.ciram_page(n, mapper) * 1024 + (a & 0x3FF) as usize] = value;
        } else {
            self.palette[Self::palette_index(a)] = value & 0x3F;
        }
    }

    /// Page CIRAM du nametable n : relit le mirroring a chaque acces.
    fn ciram_page(&self, n: usize, mapper: &dyn Mapper) -> usize {
        if let Some(page) = mapper.nt_page(n) {
            return page;
        }
        match mapper.mirroring() {
            Mirroring::Horizontal => [0, 0, 1, 1][n],
            Mirroring::Vertical => [0, 1, 0, 1][n],
            Mirroring::SingleScreenLower => 0,
            Mirroring::SingleScreenUpper => 1,
            Mirroring::FourScreen => n,
        }
    }

    /// Lecture $2004 : oam[oam_addr], masquee a $E3 si oam_addr % 4 == 2 (attributs).
    fn read_oam(&self) -> u8 {
        if self.oam_clear_read() {
            return 0xFF; // E20a2 : effacement de l'OAM secondaire en cours
        }
        if let Some(value) = self.oam_eval_read() {
            return value; // E20b3 : octet en cours d'evaluation
        }
        let value = self.oam[usize::from(self.regs.oam_addr)];
        if self.regs.oam_addr % 4 == 2 {
            value & 0xE3
        } else {
            value
        }
    }

    /// Index palette d'une adresse $3Fxx (miroirs $3F10/$3F14/$3F18/$3F1C).
    fn palette_index(addr: u16) -> usize {
        match addr & 0x1F {
            16 => 0,
            20 => 4,
            24 => 8,
            28 => 12,
            p => p as usize,
        }
    }

    /// Lecture CPU d'un registre PPU avec open bus a decroissance (E22a2) :
    /// 1) les bits "open bus" viennent du registre de decroissance ;
    /// 2) les bits definis par la PPU rafraichissent ce registre
    ///    ($2002 : bits 7-5 ; $2004 : 8 bits ; $2007 : 8 bits, ou bits 5-0 pour la palette).
    pub fn cpu_read_register(&mut self, reg: u16, mapper: &mut dyn Mapper) -> u8 {
        if reg & 0x07 == 7 {
            self.finir_v_differe(mapper);
            self.finir_ecriture_2007(mapper);
        }
        if reg & 0x07 == 7 && self.oam_busy() {
            self.ale_2007 = Some(5);
        }
        self.regs.io_latch = self.open_bus.value(self.frame);
        let v_avant = self.regs.v;
        let value = self.read_register_inner(reg, mapper);
        let mask = match reg & 7 {
            2 => 0xE0,
            4 => 0xFF,
            7 if v_avant < 0x3F00 => 0xFF,
            7 => 0x3F,
            _ => 0x00,
        };
        self.open_bus.refresh(mask, value, self.frame);
        value
    }

    /// Lecture CPU d'un registre PPU (reg = addr & 7). $2002 efface VBlank et `w` ; lu en
    /// (241, 0) il supprime le drapeau de l'image courante, lu en (241, 1)/(241, 2) la NMI.
    fn read_register_inner(&mut self, reg: u16, mapper: &mut dyn Mapper) -> u8 {
        let r = usize::from(reg & 0x07);
        if r == 7 {
            // $2007 : renvoie le buffer de lecture (ou palette | open bus), puis charge ppu_read(v).
            let v = self.regs.v;
            let value = if v < 0x3F00 {
                self.read_buffer
            } else {
                palette::read_2007(
                    self.palette[Self::palette_index(v)],
                    self.regs.io_latch,
                    self.regs.gris(),
                )
            };
            if self.oam_busy() {
                return value; // tampon et v mis a jour quelques points plus tard
            }
            // Une lecture palette charge aussi ppu_read(v - $1000) dans le buffer.
            let next = if v >= 0x3F00 { v - 0x1000 } else { v };
            self.read_buffer = self.ppu_read(next, mapper);
            self.incr_v_2007(); // E22b1 : double increment pendant le rendu
            mapper.notify_ppu_address(self.regs.v);
            return value;
        }
        if r == 4 {
            // $2004 : renvoie oam[oam_addr] sans increment ; masque a $E3 sur les attributs.
            return self.read_oam();
        }
        let mut value = self.regs.read(r as u8, self.vblank) | self.status_sprites(r); // E20b2
                                                                                       // Les drapeaux sprites sont lus a la FIN de l'acces, le VBlank au debut : si leur
                                                                                       // effacement tombe pendant la lecture, ils sont deja a 0.
        if r == 2 && self.line == self.pre_render_line && self.point == 0 {
            value &= !0x60;
        }
        if r == 2 {
            match (self.line, self.point) {
                // $2002 lu un point avant le VBlank : lit 0 et le drapeau ne sera pas
                // mis a 1 pendant cette image (pas de NMI).
                (241, 0) => self.suppress_vbl = true,
                // $2002 lu en debut de VBlank : lit 1, efface, aucune NMI pour cette image.
                (241, 1) | (241, 2) => self.nmi_suppressed = true,
                _ => {}
            }
            self.vblank = false; // $2002 efface VBlank
        }
        value
    }

    /// Lecture sans effet : meme valeur que `cpu_read_register`, sans effacer.
    pub fn cpu_peek_register(&self, reg: u16) -> u8 {
        let r = usize::from(reg & 0x07);
        if r == 7 {
            // $2007 : buffer de lecture (ou palette | open bus), sans effet de bord.
            let v = self.regs.v;
            return if v < 0x3F00 {
                self.read_buffer
            } else {
                palette::read_2007(
                    self.palette[Self::palette_index(v)],
                    self.regs.io_latch,
                    self.regs.gris(),
                )
            };
        }
        if r == 4 {
            // $2004 : oam[oam_addr] sans increment ; masque a $E3 sur les attributs.
            return self.read_oam();
        }
        self.regs.peek(r as u8, self.vblank) | self.status_sprites(r) // E20b2
    }

    /// Ecriture CPU d'un registre PPU (reg = addr & 7).
    pub fn cpu_write_register(&mut self, reg: u16, v: u8, mapper: &mut dyn Mapper) {
        let r = usize::from(reg & 0x07);
        self.open_bus.write(v, self.frame); // E22a2 : toute ecriture recharge les 8 bits
        mapper.ppu_register_write(reg & 0x07, v);
        if self.reset_ignore && matches!(r, 0 | 1 | 5 | 6) {
            return; // E29a4 : ecriture ignoree apres un reset (jusqu'a la fin du 1er VBlank)
        }
        if r == 7 {
            self.finir_v_differe(mapper);
        }
        if matches!(r, 6 | 7) {
            self.finir_ecriture_2007(mapper);
        }
        if r == 7 {
            // $2007 : io_latch tout de suite ; memoire puis increment quelques points plus tard.
            self.regs.write(7, v);
            self.ecriture_2007 = Some((7, v));
            return;
        }
        if r == 4 {
            if self.oam_busy() {
                // E20b3 : pendant le rendu, pas d'ecriture, mais oam_addr += 4 puis realignement.
                self.regs.oam_addr = self.regs.oam_addr.wrapping_add(4) & 0xFC;
            } else {
                // $2004 : ecrit oam[oam_addr] puis increment (wrap a 256).
                self.oam[usize::from(self.regs.oam_addr)] = v;
                self.regs.oam_addr = self.regs.oam_addr.wrapping_add(1);
            }
        }
        // Deuxieme ecriture $2006 : notifier le mapper avec la nouvelle adresse v.
        let second_2006 = r == 6 && self.regs.w;
        let ancien_v = self.regs.v;
        self.regs.write(r as u8, v);
        if second_2006 {
            // v ne change que quelques points plus tard (les fetchs de rendu ont un point d'avance).
            let delai = if self.oam_busy() { 3 } else { 4 };
            self.v_differe = Some((delai, self.regs.v));
            self.regs.v = ancien_v;
        }
    }

    /// Ligne NMI : VBlank active et bit 7 de $2000 pose ; forcee a faux jusqu'a la fin du
    /// VBlank si $2002 lu en (241, 1) ou (241, 2).
    pub fn nmi_line(&self) -> bool {
        !self.nmi_suppressed && self.vblank && self.regs.ctrl & 0x80 != 0
    }

    /// true une seule fois par image, au moment ou VBlank passe a 1.
    pub fn take_frame_complete(&mut self) -> bool {
        let done = self.frame_complete;
        self.frame_complete = false;
        done
    }

    /// Position courante : (ligne, point).
    pub fn position(&self) -> (u16, u16) {
        (self.line, self.point)
    }

    /// Reset a chaud (E29a4) : ctrl = mask = 0, w = 0, x = 0, buffer de lecture = 0 ;
    /// $2000/$2001/$2005/$2006 ignores jusqu'a la fin du 1er VBlank.
    /// VBlank, OAM, palette et VRAM sont conserves.
    pub fn reset(&mut self) {
        self.regs.ctrl = 0;
        self.regs.mask = 0;
        self.regs.w = false;
        self.regs.x = 0;
        self.read_buffer = 0;
        self.ecriture_2007 = None;
        self.reset_ignore = true;
    }
}

crate::etat_struct!(Ppu { line, point, frame, vblank, suppress_vbl, nmi_suppressed, frame_complete, regs, read_buffer, ciram, palette, oam, sprite_eval, sprite_overflow, nt_latch, at_latch, pat_lo_latch, pat_hi_latch, bg, framebuffer, sprite_line, sprite0_hit, open_bus, reset_ignore, pre_render_line, lines, odd_skip, rendu_retarde, oam2_adresse, oam2_debordee, oam_rendu, oam_corruption, sprite_lu, v_differe, ale_2007, ecriture_2007, octet_at, octet_bus } hors {  });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Bus;
    use crate::mapper::Mirroring;

    /// Mapper de test : memorise la derniere adresse PPU notifiee.
    struct MapperNotif {
        last: Option<u16>,
    }

    impl Mapper for MapperNotif {
        fn etat(&mut self, _f: &mut crate::etat::Flux) {}
        fn cpu_read(&mut self, _addr: u16) -> Option<u8> {
            None
        }
        fn cpu_peek(&self, _addr: u16) -> Option<u8> {
            None
        }
        fn cpu_write(&mut self, _addr: u16, _value: u8) {}
        fn ppu_read(&mut self, _addr: u16) -> u8 {
            0
        }
        fn ppu_write(&mut self, _addr: u16, _value: u8) {}
        fn ppu_peek(&self, _addr: u16) -> u8 {
            0
        }
        fn mirroring(&self) -> Mirroring {
            Mirroring::Horizontal
        }
        fn notify_ppu_address(&mut self, addr: u16) {
            self.last = Some(addr);
        }
    }

    /// Mapper espion : enregistre TOUTES les adresses PPU notifiees, dans l'ordre (E18b).
    struct Espion {
        addrs: Vec<u16>,
    }

    impl Mapper for Espion {
        fn etat(&mut self, _f: &mut crate::etat::Flux) {}
        fn cpu_read(&mut self, _addr: u16) -> Option<u8> {
            None
        }
        fn cpu_peek(&self, _addr: u16) -> Option<u8> {
            None
        }
        fn cpu_write(&mut self, _addr: u16, _value: u8) {}
        fn ppu_read(&mut self, _addr: u16) -> u8 {
            0
        }
        fn ppu_write(&mut self, _addr: u16, _value: u8) {}
        fn ppu_peek(&self, _addr: u16) -> u8 {
            0
        }
        fn mirroring(&self) -> Mirroring {
            Mirroring::Horizontal
        }
        fn notify_ppu_address(&mut self, addr: u16) {
            self.addrs.push(addr);
        }
    }

    /// Mapper de test : 8 Ko de RAM tables de motifs + mirroring configurable.
    struct MapperMem {
        mem: [u8; 0x2000],
        mir: Mirroring,
        last: Option<u16>,
    }

    impl Mapper for MapperMem {
        fn etat(&mut self, _f: &mut crate::etat::Flux) {}
        fn cpu_read(&mut self, _addr: u16) -> Option<u8> {
            None
        }
        fn cpu_peek(&self, _addr: u16) -> Option<u8> {
            None
        }
        fn cpu_write(&mut self, _addr: u16, _value: u8) {}
        fn ppu_read(&mut self, addr: u16) -> u8 {
            self.mem[usize::from(addr & 0x1FFF)]
        }
        fn ppu_write(&mut self, addr: u16, value: u8) {
            self.mem[usize::from(addr & 0x1FFF)] = value;
        }
        fn ppu_peek(&self, addr: u16) -> u8 {
            self.mem[usize::from(addr & 0x1FFF)]
        }
        fn mirroring(&self) -> Mirroring {
            self.mir
        }
        fn notify_ppu_address(&mut self, addr: u16) {
            self.last = Some(addr);
        }
    }

    #[test]
    fn notif_2006_deuxieme_ecriture() {
        let mut ppu = Ppu::new();
        let mut m = MapperNotif { last: None };
        ppu.cpu_write_register(0x2006, 0x21, &mut m); // 1re ecriture : pas de notification
        assert_eq!(m.last, None);
        ppu.cpu_write_register(0x2006, 0x08, &mut m); // 2e ecriture : v = $2108 notifie
        ppu.finir_v_differe(&mut m); // ...quelques points plus tard
        assert_eq!(m.last, Some(0x2108));
    }

    /// Tick jusqu'a la position visee (toujours atteignable en moins d'une image).
    fn tick_to(ppu: &mut Ppu, bus: &mut Bus, target: (u16, u16)) {
        while ppu.position() != target {
            ppu.tick(&mut (*bus.mapper));
        }
    }

    #[test]
    fn ppu_geometrie() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        assert_eq!(ppu.position(), (0, 0)); // mise sous tension
        for _ in 0..341 * 262 {
            ppu.tick(&mut (*bus.mapper));
        }
        assert_eq!(ppu.position(), (0, 0));
        assert_eq!(ppu.frame, 1);
    }

    #[test]
    fn vblank_set() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        tick_to(&mut ppu, &mut bus, (241, 0));
        assert!(!ppu.vblank); // encore 0 en (241, 0)
        ppu.tick(&mut (*bus.mapper)); // -> (241, 1)
        assert!(ppu.vblank);
        assert!(ppu.take_frame_complete()); // vrai une seule fois
        assert!(!ppu.take_frame_complete());
    }

    #[test]
    fn vblank_clear() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        tick_to(&mut ppu, &mut bus, (261, 1));
        assert!(!ppu.vblank); // VBlank = 0 en (261, 1)
    }

    #[test]
    fn lecture_2002_efface() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        tick_to(&mut ppu, &mut bus, (241, 1)); // VBlank = 1
        assert_eq!(ppu.cpu_read_register(0x2002, &mut (*bus.mapper)), 0x80);
        assert_eq!(ppu.cpu_read_register(0x2002, &mut (*bus.mapper)), 0x00); // VBlank efface
    }

    #[test]
    fn nmi_ligne() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        tick_to(&mut ppu, &mut bus, (241, 1)); // VBlank = 1
        assert!(!ppu.nmi_line()); // $2000 = 0 -> NMI inactive
        ppu.cpu_write_register(0x2000, 0x80, &mut (*bus.mapper));
        assert!(ppu.nmi_line()); // VBlank + bit 7 de $2000 pose
    }

    #[test]
    fn course_moins_1() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        ppu.cpu_write_register(0x2000, 0x80, &mut (*bus.mapper)); // NMI activee
        tick_to(&mut ppu, &mut bus, (241, 0)); // 1 point avant le VBlank
        assert!(!ppu.vblank);
        assert_eq!(ppu.cpu_read_register(0x2002, &mut (*bus.mapper)), 0x00); // lit 0
        ppu.tick(&mut (*bus.mapper)); // -> (241, 1) : le drapeau n'est PAS mis a 1
        assert!(!ppu.vblank);
        assert!(!ppu.nmi_line()); // pas de NMI pour cette image
        tick_to(&mut ppu, &mut bus, (261, 1)); // fin du VBlank : suppression levee
        assert!(!ppu.suppress_vbl);
        tick_to(&mut ppu, &mut bus, (241, 1)); // image suivante : VBlank normal
        assert!(ppu.vblank);
        assert!(ppu.nmi_line()); // NMI reactivee pour l'image suivante
    }

    #[test]
    fn course_0() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        ppu.cpu_write_register(0x2000, 0x80, &mut (*bus.mapper)); // NMI activee
        tick_to(&mut ppu, &mut bus, (241, 1)); // VBlank = 1
        assert_eq!(ppu.cpu_read_register(0x2002, &mut (*bus.mapper)), 0x80); // lit 1
        assert!(!ppu.vblank); // efface
        loop {
            ppu.tick(&mut (*bus.mapper));
            assert!(!ppu.nmi_line()); // aucune NMI : nmi_line() faux jusqu'a la fin du VBlank
            if ppu.position() == (261, 1) {
                break;
            }
        }
        assert!(!ppu.nmi_suppressed); // suppression levee a la fin du VBlank
    }

    #[test]
    fn course_plus_2() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        ppu.cpu_write_register(0x2000, 0x80, &mut (*bus.mapper)); // NMI activee
        tick_to(&mut ppu, &mut bus, (241, 0));
        assert!(!ppu.nmi_line()); // pas encore de VBlank
        let mut nmi_vu = false;
        for _ in 0..3 {
            ppu.tick(&mut (*bus.mapper)); // -> (241, 1), (241, 2), (241, 3)
            if ppu.nmi_line() {
                nmi_vu = true; // front montant en (241, 1) : la NMI a eu lieu
            }
        }
        assert!(nmi_vu);
        assert_eq!(ppu.position(), (241, 3));
        assert_eq!(ppu.cpu_read_register(0x2002, &mut (*bus.mapper)), 0x80); // lit 1 : au-dela -> normal
        assert!(!ppu.vblank); // efface
        assert!(!ppu.nmi_suppressed); // pas de suppression au-dela de (241, 2)
    }

    #[test]
    fn nmi_activee_pendant_vblank() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        tick_to(&mut ppu, &mut bus, (241, 5)); // en plein VBlank, NMI inactivee
        assert!(!ppu.nmi_line()); // $2000 = 0
        ppu.cpu_write_register(0x2000, 0x80, &mut (*bus.mapper)); // front montant du bit 7
        assert!(ppu.nmi_line()); // VBlank + bit 7 -> NMI (front)
    }

    // ---------- Eopt2c : region PAL (312 lignes, pre-render en 311, pas de saut impair) ----------

    #[test]
    fn pal_geometrie() {
        let ppu = Ppu::with_region(Region::Pal);
        assert_eq!(ppu.pre_render_line, 311);
        assert_eq!(ppu.lines, 312);
        assert!(!ppu.odd_skip); // pas de saut du point impair en PAL
    }

    #[test]
    fn pal_image_complete() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::with_region(Region::Pal);
        for _ in 0..341 * 312 {
            // une image PAL : 341 x 312 points, impaire non raccourcie
            ppu.tick(&mut (*bus.mapper));
        }
        assert_eq!(ppu.position(), (0, 0));
        assert_eq!(ppu.frame, 1);
        for _ in 0..341 * 312 {
            // image impaire : pas de saut du point impair -> meme longueur
            ppu.tick(&mut (*bus.mapper));
        }
        assert_eq!(ppu.position(), (0, 0));
        assert_eq!(ppu.frame, 2);
    }

    #[test]
    fn pal_vblank() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::with_region(Region::Pal);
        tick_to(&mut ppu, &mut bus, (241, 0));
        assert!(!ppu.vblank); // encore 0 en (241, 0)
        ppu.tick(&mut (*bus.mapper)); // -> (241, 1) : pose comme NTSC
        assert!(ppu.vblank);
        tick_to(&mut ppu, &mut bus, (311, 0));
        assert!(ppu.vblank); // toujours pose avant la fin du VBlank
        ppu.tick(&mut (*bus.mapper)); // -> (311, 1) : VBlank = 0
        assert!(!ppu.vblank);
    }

    #[test]
    fn pal_frame_complete_once() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::with_region(Region::Pal);
        tick_to(&mut ppu, &mut bus, (241, 1)); // VBlank pose
        assert!(ppu.take_frame_complete()); // vrai une seule fois par image
        assert!(!ppu.take_frame_complete());
    }

    #[test]
    fn pal_sprite_flags_efface_311() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::with_region(Region::Pal);
        ppu.sprite_overflow = true;
        ppu.sprite0_hit = true;
        ppu.line = 310;
        ppu.point = 340;
        assert!(ppu.sprite_overflow); // toujours pose avant la fin du VBlank
        assert!(ppu.sprite0_hit);
        ppu.tick(&mut (*bus.mapper)); // -> (311, 0) : toujours pose
        assert!(ppu.sprite_overflow);
        assert!(ppu.sprite0_hit);
        ppu.tick(&mut (*bus.mapper)); // -> (311, 1) : efface
        assert!(!ppu.sprite_overflow);
        assert!(!ppu.sprite0_hit);
    }

    #[test]
    fn image_impaire() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        ppu.cpu_write_register(0x2001, 0x18, &mut (*bus.mapper)); // rendu actif
                                                                  // Image pair : 341 x 262 points ; image impaire : un point de moins.
        for _ in 0..(341 * 262 + 341 * 262 - 1) {
            ppu.tick(&mut (*bus.mapper));
        }
        assert_eq!(ppu.position(), (0, 0));
        assert_eq!(ppu.frame, 2);
    }

    #[test]
    fn image_impaire_sans_rendu() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new(); // mask = 0 -> pas de saut, meme en impaire
        for _ in 0..(341 * 262 + 341 * 262) {
            ppu.tick(&mut (*bus.mapper));
        }
        assert_eq!(ppu.position(), (0, 0));
        assert_eq!(ppu.frame, 2);
    }

    #[test]
    fn lecture_bufferisee() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        ppu.cpu_write_register(0x2006, 0x00, &mut m);
        ppu.cpu_write_register(0x2006, 0x10, &mut m); // v = $0010
        m.mem[0x10] = 0xAB;
        assert_eq!(ppu.cpu_read_register(0x2007, &mut m), 0); // buffer ancien (vide)
        assert_eq!(ppu.read_buffer, 0xAB); // ppu_read($0010) charge le buffer
        assert_eq!(ppu.regs.v, 0x0011); // v += 1
        assert_eq!(m.last, Some(0x0011)); // notification avec la nouvelle adresse
    }

    #[test]
    fn palette_non_bufferisee() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        ppu.cpu_write_register(0x2006, 0x3F, &mut m);
        ppu.cpu_write_register(0x2006, 0x01, &mut m); // v = $3F01
        ppu.cpu_write_register(0x2007, 0x7A, &mut m);
        ppu.finir_ecriture_2007(&mut m);
        assert_eq!(ppu.palette[1], 0x3A); // masquee a $3F (0x7A & $3F)
                                          // Lecture palette : non bufferisee -> renvoie palette | (io_latch & $C0) directement.
        ppu.regs.v = 0x3F01;
        assert_eq!(ppu.cpu_read_register(0x2007, &mut m), 0x7A); // 0x3A | (0x7A & $C0)
                                                                 // Lecture "shadow" : read_buffer = ppu_read(v - $1000). v=$3F01 -> $2F01,
                                                                 // nametable n=3 (offset $300), Horizontal -> page 1.
        ppu.regs.v = 0x3F01;
        ppu.ciram[1024 + (0x2F01 & 0x3FF)] = 0xCD;
        ppu.cpu_read_register(0x2007, &mut m);
        assert_eq!(ppu.read_buffer, 0xCD); // shadow read charge le buffer depuis la CIRAM
    }

    #[test]
    fn palette_miroir_10() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        for (lo, dst) in [(0x10u8, 0usize), (0x14, 4), (0x18, 8), (0x1C, 12)] {
            ppu.cpu_write_register(0x2006, 0x3F, &mut m);
            ppu.cpu_write_register(0x2006, lo, &mut m); // v = $3F1x
            ppu.cpu_write_register(0x2007, 0x2A, &mut m);
            ppu.finir_ecriture_2007(&mut m);
            assert_eq!(ppu.palette[dst], 0x2A); // $3F1x est un miroir de $3F0x
        }
    }

    #[test]
    fn gris_lecture_palette() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        ppu.cpu_write_register(0x2006, 0x3F, &mut m);
        ppu.cpu_write_register(0x2006, 0x01, &mut m); // v = $3F01
        ppu.cpu_write_register(0x2007, 0x7A, &mut m); // palette[1] = 0x3A, io_latch = 0x7A
        ppu.finir_ecriture_2007(&mut m);
        assert_eq!(ppu.palette[1], 0x3A);
        ppu.regs.v = 0x3F01;
        assert_eq!(ppu.cpu_read_register(0x2007, &mut m), 0x7A); // couleur : 0x3A | (0x7A & $C0)
        ppu.regs.mask = 0x01; // mode niveaux de gris ($2001 bit 0)
        ppu.regs.v = 0x3F01; // chaque lecture incremente v
        assert_eq!(ppu.cpu_read_register(0x2007, &mut m), 0x30); // (0x3A | $40) & $30
        ppu.regs.v = 0x3F01;
        assert_eq!(ppu.cpu_peek_register(0x2007), 0x30); // peek sans effet de bord
    }

    #[test]
    fn increment_32() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        ppu.regs.ctrl = 0x04; // bit 2 : increment de $32
        ppu.regs.v = 0x7FFF;
        ppu.cpu_read_register(0x2007, &mut m);
        assert_eq!(ppu.regs.v, 0x001F); // +32 avec wrap a $8000
    }

    #[test]
    fn mirroring_vertical() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Vertical,
            last: None,
        };
        ppu.cpu_write_register(0x2006, 0x20, &mut m);
        ppu.cpu_write_register(0x2006, 0x00, &mut m); // v = $2000
        ppu.cpu_write_register(0x2007, 0xAB, &mut m);
        ppu.finir_ecriture_2007(&mut m);
        assert_eq!(ppu.ciram[0], 0xAB); // n=0 -> page 0
        ppu.regs.v = 0x2800; // n=2 -> aussi page 0 en mirroring vertical
        ppu.cpu_read_register(0x2007, &mut m); // renvoie le buffer ancien...
        assert_eq!(ppu.read_buffer, 0xAB); // ...mais $2800 est visible a $2000
    }

    #[test]
    fn mirroring_horizontal() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        ppu.cpu_write_register(0x2006, 0x20, &mut m);
        ppu.cpu_write_register(0x2006, 0x00, &mut m); // v = $2000
        ppu.cpu_write_register(0x2007, 0xCD, &mut m);
        ppu.finir_ecriture_2007(&mut m);
        assert_eq!(ppu.ciram[0], 0xCD); // n=0 -> page 0
        ppu.regs.v = 0x2400; // n=1 -> aussi page 0 en mirroring horizontal
        ppu.cpu_read_register(0x2007, &mut m);
        assert_eq!(ppu.read_buffer, 0xCD); // $2400 est visible a $2000
    }

    #[test]
    fn oam_rw() {
        let mut ppu = Ppu::new();
        let mut m = MapperNotif { last: None };
        ppu.cpu_write_register(0x2003, 0x10, &mut m); // oam_addr = $10
        assert_eq!(ppu.regs.oam_addr, 0x10);
        ppu.cpu_write_register(0x2004, 0xAB, &mut m); // oam[$10] = $AB, oam_addr = $11
        assert_eq!(ppu.oam[0x10], 0xAB);
        assert_eq!(ppu.regs.oam_addr, 0x11);
        ppu.cpu_write_register(0x2003, 0x10, &mut m);
        assert_eq!(ppu.cpu_read_register(0x2004, &mut m), 0xAB); // sans increment
        assert_eq!(ppu.regs.oam_addr, 0x10);
    }

    #[test]
    fn oam_attr_masque() {
        let mut ppu = Ppu::new();
        let mut m = MapperNotif { last: None };
        ppu.cpu_write_register(0x2003, 0x02, &mut m); // index 2 : octet d'attributs
        ppu.cpu_write_register(0x2004, 0xFF, &mut m); // oam[2] = FF, oam_addr = 3
        assert_eq!(ppu.oam[2], 0xFF); // ecriture non masquee
        ppu.cpu_write_register(0x2003, 0x02, &mut m); // retour a l'index 2
        assert_eq!(ppu.cpu_read_register(0x2004, &mut m), 0xE3); // FF & E3
    }

    #[test]
    fn oam_lecture_sans_incr() {
        let mut ppu = Ppu::new();
        let mut m = MapperNotif { last: None };
        ppu.cpu_write_register(0x2003, 0x04, &mut m);
        ppu.cpu_write_register(0x2004, 0xCD, &mut m); // oam[$04] = $CD, oam_addr = $05
        ppu.cpu_write_register(0x2004, 0xEF, &mut m); // oam[$05] = $EF, oam_addr = $06
        assert_eq!(ppu.regs.oam_addr, 0x06);
        ppu.cpu_write_register(0x2003, 0x05, &mut m);
        assert_eq!(ppu.cpu_read_register(0x2004, &mut m), 0xEF); // oam[$05]
        assert_eq!(ppu.regs.oam_addr, 0x05); // lecture sans increment
        assert_eq!(ppu.cpu_read_register(0x2004, &mut m), 0xEF); // idem
        assert_eq!(ppu.regs.oam_addr, 0x05);
    }

    #[test]
    fn miroir_3000() {
        let mut ppu = Ppu::new();
        let mut m = MapperMem {
            mem: [0; 0x2000],
            mir: Mirroring::Horizontal,
            last: None,
        };
        ppu.cpu_write_register(0x2006, 0x30, &mut m);
        ppu.cpu_write_register(0x2006, 0x50, &mut m); // v = $3050
        ppu.cpu_write_register(0x2007, 0xEF, &mut m);
        ppu.finir_ecriture_2007(&mut m);
        assert_eq!(ppu.ciram[0x50], 0xEF); // $3050 est un miroir de $2050
    }

    #[test]
    fn ecriture_2006_au_milieu_d_un_fetch_donne_une_adresse_hybride() {
        let mut ppu = Ppu::new();
        ppu.line = 10;
        ppu.point = 7;
        ppu.regs.mask = 0x18;
        ppu.rendu_retarde = [true; 3];
        ppu.regs.v = 0x2C19;
        let mut espion = Espion { addrs: Vec::new() };
        ppu.cpu_write_register(0x2006, 0x2F, &mut espion);
        ppu.cpu_write_register(0x2006, 0x00, &mut espion);
        assert_eq!(ppu.regs.v, 0x2C19); // pas encore change
        for _ in 0..3 {
            ppu.tick(&mut espion);
        }
        assert_eq!(ppu.regs.v, 0x2F00);
        // coarse X avance au point 8 : octet bas $1A garde, partie haute du nouveau v.
        assert!(espion.addrs.contains(&0x2F1A));
    }

    #[test]
    fn lecture_2007_pendant_le_rendu_remplit_le_tampon_4_points_plus_tard() {
        let mut ppu = Ppu::new();
        ppu.line = 10;
        ppu.point = 0;
        ppu.regs.mask = 0x18;
        ppu.rendu_retarde = [true; 3];
        ppu.regs.v = 0x2000;
        ppu.ciram[0] = 0x5A; // nametable
        ppu.ciram[0x3C0] = 0xC3; // attribut, lu au point 3
        ppu.read_buffer = 0x11;
        let mut espion = Espion { addrs: Vec::new() };
        assert_eq!(ppu.cpu_read_register(0x2007, &mut espion), 0x11);
        for _ in 0..3 {
            ppu.tick(&mut espion);
        }
        assert_eq!((ppu.read_buffer, ppu.regs.v), (0x11, 0x2000));
        ppu.tick(&mut espion);
        assert_eq!(ppu.read_buffer, 0xC3); // dernier octet lu par les fetchs
        assert_eq!(ppu.regs.v, 0x3001); // coarse X et Y avancent ensemble
    }

    #[test]
    fn fin_de_ligne_nametable_factice_avec_l_ancien_v() {
        let mut ppu = Ppu::new();
        ppu.line = 10;
        ppu.point = 255;
        ppu.regs.mask = 0x18;
        ppu.rendu_retarde = [true; 3];
        ppu.regs.v = 0x2005;
        ppu.regs.t = 0x0000;
        let mut espion = Espion { addrs: Vec::new() };
        ppu.tick(&mut espion);
        assert_eq!(ppu.regs.v, 0x3006); // point 256 : coarse X et fine Y
        ppu.tick(&mut espion);
        assert!(espion.addrs.contains(&0x2006)); // point 257 : lu avant la copie de t
        assert_eq!(ppu.regs.v, 0x3000);
    }

    #[test]
    fn ecriture_2007_differee_couleur_puis_increment() {
        let mut ppu = Ppu::new();
        ppu.line = 245;
        ppu.regs.v = 0x3F00;
        let mut espion = Espion { addrs: Vec::new() };
        ppu.cpu_write_register(0x2007, 0x21, &mut espion);
        for _ in 0..5 {
            ppu.tick(&mut espion);
        }
        assert_eq!((ppu.palette[0], ppu.regs.v), (0, 0x3F00));
        ppu.tick(&mut espion); // 6e point : la memoire est ecrite
        assert_eq!((ppu.palette[0], ppu.regs.v), (0x21, 0x3F00));
        ppu.tick(&mut espion); // 7e point : v avance
        assert_eq!(ppu.regs.v, 0x3F01);
    }

    #[test]
    fn seconde_ecriture_2006_hors_rendu_differee_de_4_points() {
        let mut ppu = Ppu::new();
        ppu.line = 245;
        let mut espion = Espion { addrs: Vec::new() };
        ppu.cpu_write_register(0x2006, 0x3F, &mut espion);
        ppu.cpu_write_register(0x2006, 0x05, &mut espion);
        for _ in 0..3 {
            ppu.tick(&mut espion);
        }
        assert_eq!(ppu.regs.v, 0);
        ppu.tick(&mut espion);
        assert_eq!(ppu.regs.v, 0x3F05);
    }

    #[test]
    fn lecture_2007_pendant_le_fond_detourne_le_plan_bas() {
        let mut ppu = Ppu::new();
        ppu.line = 10;
        ppu.point = 4;
        ppu.regs.mask = 0x18;
        ppu.rendu_retarde = [true; 3];
        ppu.nt_latch = 0xF0;
        ppu.octet_at = 0xFF;
        ppu.ale_2007 = Some(1);
        let mut espion = Espion { addrs: Vec::new() };
        ppu.tick(&mut espion);
        assert!(espion.addrs.contains(&0x0FFF));
        assert!(!espion.addrs.contains(&0x0F00));
    }

    /// E18b : une ligne visible complete -> motif NT, AT, BG lo, BG hi ; 34 fetchs de tuile ;
    /// lectures NT factices en 337 et 339.
    #[test]
    fn ordre_des_acces() {
        let mut ppu = Ppu::new();
        ppu.line = 5; // ligne visible
        ppu.point = 0;
        ppu.regs.mask = 0x18; // rendu actif
        ppu.rendu_retarde = [true; 3]; // deja actif aux points precedents
        let mut espion = Espion { addrs: Vec::new() };

        // Un tick par point : associe les adresses notifiees au point atteint.
        let mut par_dot: Vec<Vec<u16>> = vec![Vec::new(); 341];
        for _ in 0..340 {
            let avant = espion.addrs.len();
            ppu.tick(&mut espion); // avance a (line, point+1) et fait les fetchs de ce point
            par_dot[ppu.point as usize].extend_from_slice(&espion.addrs[avant..]);
        }

        // Motif NT, AT, BG lo, BG hi sur la premiere periode (points 1-8).
        assert_eq!(par_dot[1], vec![0x2000]); // phase 1 : NT a $2000 | (v & $0FFF), v = 0
        assert_eq!(par_dot[3].len(), 1); // phase 3 : AT
        assert_eq!(par_dot[5].len(), 1); // phase 5 : motif bas
        assert_eq!(par_dot[7].len(), 1); // phase 7 : motif haut
        assert!(par_dot[2].is_empty()); // phases paires sans lecture (sauf inc en 8)
        assert!(par_dot[4].is_empty());
        assert!(par_dot[6].is_empty());
        assert!(par_dot[8].is_empty()); // phase 0 : inc_coarse_x, pas d'acces

        // 34 fetchs de tuile (32 + 2 de prechargement) = 68 lectures tables de motifs (< $2000).
        let tuiles: usize = espion.addrs.iter().filter(|&&a| a < 0x2000).count();
        assert_eq!(tuiles, 68 + 16); // E21a2 : + 16 lectures de motifs de sprites (257-320)

        // Lectures NT factices en 337 et 339 : une lecture nametable ($2000-$3EFF) chacune.
        let nt_factice = |dot: usize| {
            par_dot[dot]
                .iter()
                .filter(|&&a| (0x2000..0x3F00).contains(&a))
                .count()
        };
        assert_eq!(nt_factice(337), 1);
        assert_eq!(nt_factice(339), 1);

        // Total des acces memoire PPU sur la ligne : 128 (points 1-256) + 8 (321-336) + 2 factices.
        assert_eq!(espion.addrs.len(), 138 + 32); // E21a2 : + 32 acces des fetchs de sprites
    }

    /// E18b : mask = 0 -> aucun acces memoire PPU sur une ligne visible.
    #[test]
    fn pas_de_fetch_sans_rendu() {
        let mut ppu = Ppu::new();
        ppu.line = 5; // ligne visible
        ppu.point = 0;
        ppu.regs.mask = 0; // rendu inactive
        let mut espion = Espion { addrs: Vec::new() };
        for _ in 0..340 {
            ppu.tick(&mut espion);
        }
        assert!(espion.addrs.is_empty());
    }

    #[test]
    fn reset_ppu() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        let mut ppu = Ppu::new();
        ppu.cpu_write_register(0, 0x80, &mut (*bus.mapper));
        ppu.cpu_write_register(1, 0x1E, &mut (*bus.mapper));
        ppu.cpu_write_register(5, 0x7D, &mut (*bus.mapper)); // x = 5, w = 1
        ppu.oam[0] = 0x42;
        ppu.palette[0] = 0x21;
        ppu.read_buffer = 0x99;
        ppu.reset();
        assert_eq!((ppu.regs.ctrl, ppu.regs.mask, ppu.regs.x), (0, 0, 0));
        assert!(!ppu.regs.w);
        assert_eq!(ppu.read_buffer, 0);
        assert_eq!((ppu.oam[0], ppu.palette[0]), (0x42, 0x21)); // conserves
        ppu.cpu_write_register(0, 0x80, &mut (*bus.mapper)); // ignoree
        ppu.cpu_write_register(6, 0x21, &mut (*bus.mapper)); // ignoree : w reste 0
        assert_eq!(ppu.regs.ctrl, 0);
        assert!(!ppu.regs.w);
        tick_to(&mut ppu, &mut bus, (261, 1)); // fin du 1er VBlank
        ppu.cpu_write_register(0, 0x80, &mut (*bus.mapper));
        assert_eq!(ppu.regs.ctrl, 0x80);
    }
}

#[cfg(test)]
mod tests_2002_sprites {
    use super::*;

    #[test]
    fn point_339_rearme_les_sprites_seulement_avec_rendu() {
        let bus = crate::bus::Bus::for_test_with_prg(&[0xEA]);
        let mut mapper = bus.mapper;
        for (rendu, actif) in [(false, true), (true, false)] {
            let mut ppu = Ppu::new();
            ppu.line = 10;
            ppu.point = 338;
            ppu.rendu_retarde = [rendu; 3];
            ppu.sprite_line.slots[0].x = 80;
            ppu.sprite_line.slots[0].actif = true;
            ppu.tick(mapper.as_mut());
            assert_eq!(ppu.sprite_line.slots[0].actif, actif, "rendu = {rendu}");
        }
    }

    #[test]
    fn pipeline_fond_voit_2001_en_retard() {
        let bus = crate::bus::Bus::for_test_with_prg(&[0xEA]);
        let mut mapper = bus.mapper;
        let mut ppu = Ppu::new();
        ppu.line = 10;
        ppu.point = 20;
        ppu.bg.pat_lo = 1;
        ppu.regs.mask = 0x08;
        for _ in 0..3 {
            ppu.tick(mapper.as_mut());
        }
        assert_eq!(ppu.bg.pat_lo, 1);
        ppu.tick(mapper.as_mut());
        assert_eq!(ppu.bg.pat_lo, 2);
    }

    #[test]
    fn saut_impair_voit_2001_en_retard() {
        let bus = crate::bus::Bus::for_test_with_prg(&[0xEA]);
        let mut mapper = bus.mapper;
        let mut ppu = Ppu::new();
        ppu.frame = 1;
        ppu.line = ppu.pre_render_line;
        ppu.point = 337;
        ppu.tick(mapper.as_mut());
        ppu.regs.mask = 0x08; // trop tard pour le saut
        ppu.tick(mapper.as_mut());
        ppu.tick(mapper.as_mut());
        assert_eq!(ppu.position(), (ppu.pre_render_line, 340));
    }

    #[test]
    fn drapeaux_sprites_effaces_pendant_la_lecture() {
        let bus = crate::bus::Bus::for_test_with_prg(&[0xEA]);
        let mut mapper = bus.mapper;
        let mut ppu = Ppu::new();
        ppu.vblank = true;
        ppu.sprite0_hit = true;
        ppu.sprite_overflow = true;
        ppu.line = ppu.pre_render_line;
        ppu.point = 0; // l'effacement tombe au point suivant, pendant la lecture
        assert_eq!(ppu.cpu_read_register(2, mapper.as_mut()) & 0xE0, 0x80);
    }
}
