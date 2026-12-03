//! Rendu des sprites (E21) : adresse des motifs (E21a1), fetchs 257-320 (E21a2),
//! composition avec le fond (E21b), sprite 0 hit (E21c1).

use super::Ppu;
use crate::mapper::Mapper;

/// Un emplacement de sprite charge pour la ligne (motifs deja retournes si flip horizontal).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SpriteSlot {
    pub pat_lo: u8,
    pub pat_hi: u8,
    pub attr: u8,
    /// Compteur avant affichage (charge avec l'abscisse X du sprite).
    pub x: u8,
    pub is_sprite0: bool,
    /// Compteur arrive a zero : le registre a decalage est affiche et decale.
    pub actif: bool,
}

/// Les 8 emplacements d'une ligne ; `count` = nombre de sprites charges (les autres sont vides).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SpriteLine {
    pub slots: [SpriteSlot; 8],
    pub count: u8,
}

/// Resultat de la composition des sprites a un x donne (E21b1).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SpritePixel {
    /// Couleur 0-3 du sprite gagnant (0 = aucun sprite opaque).
    pub px: u8,
    /// Palette de sprite 0-3 (attr & 3) du gagnant.
    pub pal: u8,
    /// Gagnant derriere le fond (attr & 0x20).
    pub behind: bool,
    /// Le sprite 0 a un pixel opaque a ce x, MEME s'il ne gagne pas (pour le sprite 0 hit, E21c1).
    pub sprite0: bool,
}

impl SpriteLine {
    /// Les compteurs arrives a zero commencent a afficher leur sprite.
    pub fn activer(&mut self) {
        for slot in &mut self.slots {
            slot.actif |= slot.x == 0;
        }
    }

    /// Composition du point courant : le PREMIER emplacement actif et opaque (ordre 0 a 7) l'emporte.
    pub fn courant(&self) -> SpritePixel {
        let mut out = SpritePixel::default();
        for slot in self.slots.iter().filter(|s| s.actif) {
            let px = ((slot.pat_hi >> 7) << 1) | (slot.pat_lo >> 7);
            if px == 0 {
                continue; // transparent : l'emplacement suivant peut gagner
            }
            if slot.is_sprite0 {
                out.sprite0 = true;
            }
            if out.px == 0 {
                out.px = px;
                out.pal = slot.attr & 3;
                out.behind = slot.attr & 0x20 != 0;
            }
        }
        out
    }

    /// Fin d'un point 1-256 : les compteurs avancent toujours (meme rendu coupe),
    /// les registres des sprites affiches ne se decalent qu'avec le rendu.
    pub fn avancer(&mut self, rendu: bool) {
        for slot in &mut self.slots {
            if !slot.actif {
                slot.x = slot.x.saturating_sub(1);
            } else if rendu {
                slot.pat_lo <<= 1;
                slot.pat_hi <<= 1;
            }
        }
    }

    /// Point 339 avec rendu actif : les compteurs repartent en comptage.
    pub fn armer(&mut self) {
        for slot in &mut self.slots {
            slot.actif = false;
        }
    }
}

/// Adresse du plan BAS du motif d'un sprite (le plan haut est a +8).
/// `row` = ligne dans le sprite (0 a height - 1) AVANT flip vertical ; `attr & 0x80` = flip vertical.
/// - 8x8 : table choisie par `ctrl & 0x08` ;
/// - 8x16 : table = bit 0 de la tuile, tuile paire = moitie haute, tuile + 1 = moitie basse.
pub fn sprite_pattern_addr(tile: u8, row: u16, attr: u8, height: u16, ctrl: u8) -> u16 {
    let mut row = row;
    if attr & 0x80 != 0 {
        row = height - 1 - row; // flip vertical
    }
    if height == 16 {
        let table = u16::from(tile & 1) * 0x1000;
        let mut t = u16::from(tile & 0xFE);
        if row >= 8 {
            t += 1;
            row -= 8;
        }
        table + t * 16 + row
    } else {
        let table = if ctrl & 0x08 != 0 { 0x1000 } else { 0x0000 };
        table + u16::from(tile) * 16 + row
    }
}

/// Octet de motif charge dans un emplacement : inverse si flip horizontal (`attr & 0x40`).
pub fn load_pattern(byte: u8, attr: u8) -> u8 {
    if attr & 0x40 != 0 {
        byte.reverse_bits()
    } else {
        byte
    }
}

impl Ppu {
    /// Fetchs des sprites (E21a2), appele par `tick` apres `sprite_eval_dot`.
    /// Lignes 0-239 et pre-render, rendu actif, points 257-320 : 8 emplacements x 8 points.
    /// Point k (1-8) de l'emplacement i : 1 et 3 = lectures NT "poubelle", 5 = motif bas, 7 = motif haut.
    /// Emplacement vide : tuile $FF quand meme lue (donnees ignorees) ; ces acces comptent pour le MMC3.
    /// Ligne pre-render : sprites de la ligne 0 tires de l'ancienne OAM secondaire.
    pub(super) fn sprite_fetch_dot(&mut self, mapper: &mut dyn Mapper) {
        let (line, dot) = (self.line, self.point);
        if !self.rendu_retarde[2]
            || !(line <= 239 || line == self.pre_render_line)
            || !(257..=320).contains(&dot)
        {
            return;
        }
        let i = usize::from((dot - 257) / 8);
        // La ligne pre-render recharge l'OAM secondaire laissee par la ligne 239.
        let found = self.sprite_eval.found;
        let lu = self.sprite_eval.secondary[usize::from(self.oam2_adresse)];
        let [y, tile, attr] = self.sprite_lu;
        let height = self.sprite_height();
        let row = line.wrapping_sub(u16::from(y)) & (height - 1);
        // La pre-render compare avec (ligne & $FF) : un sprite hors plage reste transparent.
        let visible = i < usize::from(found)
            && (line != self.pre_render_line
                || super::sprites::SpriteEval::in_range(line & 0xFF, y, height));
        let addr = sprite_pattern_addr(tile, row, attr, height, self.regs.ctrl);
        match (dot - 257) % 8 {
            0 | 2 => {
                if dot == 257 {
                    mapper.ppu_phase(true);
                    self.sprite_line.count = found;
                }
                let v = self.regs.v;
                let _ = self.read_bg(0x2000 | (v & 0x0FFF), mapper); // NT "poubelle"
            }
            4 => {
                let b = self.read_bg(addr, mapper);
                self.sprite_line.slots[i].pat_lo = if visible { load_pattern(b, attr) } else { 0 };
            }
            6 => {
                let b = self.read_bg(addr + 8, mapper);
                let slot = &mut self.sprite_line.slots[i];
                slot.pat_hi = if visible { load_pattern(b, attr) } else { 0 };
                slot.attr = attr;
                slot.x = lu;
                slot.is_sprite0 = i == 0 && self.sprite_eval.sprite0_in_range;
            }
            _ => {}
        }
    }

    /// Pixel des sprites au x donne (E21b2), apres masquage : aucun sprite
    /// si `mask & 0x10 == 0`, ni si x < 8 avec `mask & 0x04 == 0`.
    pub(super) fn sprite_at(&self, x: usize) -> SpritePixel {
        let mask = self.regs.mask;
        if mask & 0x10 == 0 || (x < 8 && mask & 0x04 == 0) {
            return SpritePixel::default();
        }
        self.sprite_line.courant()
    }
}

crate::etat_struct!(SpriteSlot { pat_lo, pat_hi, attr, x, is_sprite0, actif } hors {  });
crate::etat_struct!(SpriteLine { slots, count } hors {  });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresse_8x8() {
        assert_eq!(sprite_pattern_addr(0x42, 3, 0x00, 8, 0x08), 0x1423);
        assert_eq!(sprite_pattern_addr(0x42, 3, 0x00, 8, 0x00), 0x0423);
    }

    #[test]
    fn adresse_8x8_flip_v() {
        assert_eq!(sprite_pattern_addr(0x42, 0, 0x80, 8, 0x00), 0x0427);
    }

    #[test]
    fn adresse_8x16_bas() {
        assert_eq!(sprite_pattern_addr(0x43, 10, 0x00, 16, 0x00), 0x1432);
        assert_eq!(sprite_pattern_addr(0x43, 2, 0x00, 16, 0x00), 0x1422);
    }

    #[test]
    fn adresse_8x16_flip() {
        assert_eq!(sprite_pattern_addr(0x42, 0, 0x80, 16, 0x08), 0x0437);
    }

    #[test]
    fn flip_horizontal() {
        assert_eq!(load_pattern(0b1100_0001, 0x40), 0b1000_0011);
        assert_eq!(load_pattern(0b1100_0001, 0x00), 0b1100_0001);
    }

    // ---------- E21a2 : fetchs 257-320 dans le Ppu ----------

    use crate::mapper::Mirroring;

    /// Mapper espion : CHR en RAM + journal (point, adresse) de chaque acces notifie.
    struct Espion {
        mem: [u8; 0x2000],
        log: Vec<u16>,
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
            Mirroring::Horizontal
        }
        fn notify_ppu_address(&mut self, addr: u16) {
            self.log.push(addr);
        }
    }

    fn espion() -> Espion {
        Espion {
            mem: [0; 0x2000],
            log: Vec::new(),
        }
    }

    /// PPU en (line, 0), rendu actif, OAM hors ecran (Y = $FF).
    fn ppu_ligne(line: u16) -> Ppu {
        let mut ppu = Ppu::new();
        ppu.oam = [0xFF; 256];
        ppu.regs.mask = 0x18;
        ppu.line = line;
        ppu.point = 0;
        ppu
    }

    fn jusqu_a(ppu: &mut Ppu, m: &mut Espion, cible: (u16, u16)) {
        while ppu.position() != cible {
            ppu.tick(m);
        }
    }

    #[test]
    fn fetch_un_sprite() {
        let mut ppu = ppu_ligne(20);
        ppu.oam[0..4].copy_from_slice(&[17, 0x42, 0x41, 100]); // Y = 17 : row = 3, palette 1, flip H
        let mut m = espion();
        m.mem[0x0423] = 0b1100_0000; // plan bas, ligne 3 de la tuile $42
        m.mem[0x042B] = 0b0000_0001; // plan haut
        jusqu_a(&mut ppu, &mut m, (20, 320));
        let l = ppu.sprite_line;
        assert_eq!(l.count, 1);
        assert_eq!(l.slots[0].pat_lo, 0b0000_0011); // retourne (flip H)
        assert_eq!(l.slots[0].pat_hi, 0b1000_0000);
        assert_eq!((l.slots[0].attr, l.slots[0].x), (0x41, 100));
        assert!(l.slots[0].is_sprite0);
    }

    #[test]
    fn pre_render_prepare_la_ligne_0() {
        // OAM secondaire restee de la ligne 239 ; la pre-render compare avec 261 & $FF = 5.
        for (y, attendu) in [(0, 0x81), (200, 0x00)] {
            let mut ppu = ppu_ligne(261);
            ppu.sprite_eval.found = 1;
            ppu.sprite_eval.secondary[0..4].copy_from_slice(&[y, 0x42, 0x00, 10]);
            let mut m = espion();
            m.mem[0x0425] = 0x81;
            jusqu_a(&mut ppu, &mut m, (261, 320));
            assert_eq!(ppu.sprite_line.slots[0].pat_lo, attendu, "y = {y}");
        }
    }

    #[test]
    fn huit_emplacements_meme_vides() {
        let mut ppu = ppu_ligne(20);
        let mut m = espion();
        jusqu_a(&mut ppu, &mut m, (20, 256));
        m.log.clear();
        jusqu_a(&mut ppu, &mut m, (20, 320));
        // 8 emplacements x (2 NT poubelle + 2 motifs) = 32 acces, meme sans sprite.
        assert_eq!(m.log.len(), 32);
        assert_eq!(ppu.sprite_line.count, 0);
        // Emplacement vide : tuile $FF (table $0000 en 8x8) -> $0FFx.
        assert_eq!(m.log[2] & 0xFFF0, 0x0FF0);
    }

    #[test]
    fn fronts_a12_sprites() {
        // Fond en $0000, sprites en $1000 : aucun front de A12 pendant le fond ; pendant les sprites,
        // un front par emplacement (la lecture NT "poubelle" repasse A12 a 0), le 1er au point 261.
        // Le MMC3 (E28) filtre ces fronts rapproches : il n'en compte qu'UN par ligne.
        let mut ppu = ppu_ligne(20);
        ppu.regs.ctrl = 0x08;
        let mut m = espion();
        jusqu_a(&mut ppu, &mut m, (20, 0));
        let mut fronts = Vec::new();
        let mut a12 = false;
        for _ in 0..341 {
            let avant = m.log.len();
            ppu.tick(&mut m);
            for &a in &m.log[avant..] {
                let haut = a & 0x1000 != 0;
                if haut && !a12 {
                    fronts.push(ppu.point);
                }
                a12 = haut;
            }
        }
        assert_eq!(fronts, vec![261, 269, 277, 285, 293, 301, 309, 317]);
    }

    #[test]
    fn ligne_261_aucun_sprite_pour_la_ligne_0() {
        let mut ppu = ppu_ligne(261);
        ppu.sprite_line.count = 5;
        let mut m = espion();
        jusqu_a(&mut ppu, &mut m, (261, 320));
        assert_eq!(ppu.sprite_line.count, 0);
    }

    // ---------- E21b1 : composition pure (SpriteLine::pixel) ----------

    /// Emplacement plein (couleur 1 sur 8 pixels) a l'abscisse x.
    fn plein(x: u8, attr: u8, sprite0: bool) -> SpriteSlot {
        SpriteSlot {
            pat_lo: 0xFF,
            pat_hi: 0x00,
            attr,
            x,
            is_sprite0: sprite0,
            actif: false,
        }
    }

    /// Pixel affiche a l'abscisse x, en partant du debut de la ligne.
    fn a(mut l: SpriteLine, x: u8) -> SpritePixel {
        for _ in 0..x {
            l.activer();
            l.avancer(true);
        }
        l.activer();
        l.courant()
    }

    #[test]
    fn compteur_sans_rendu_mais_pas_le_decalage() {
        let mut l = SpriteLine::default();
        l.slots[0] = plein(2, 0, false);
        for _ in 0..20 {
            l.activer();
            l.avancer(false);
        }
        assert!(l.slots[0].actif);
        assert_eq!(l.slots[0].pat_lo, 0xFF);
    }

    #[test]
    fn pixel_dans_les_8_colonnes() {
        let mut l = SpriteLine::default();
        l.slots[0] = plein(100, 0x02, false);
        l.count = 1;
        assert_eq!(a(l, 99).px, 0);
        assert_eq!(a(l, 100).px, 1);
        assert_eq!(a(l, 107).px, 1);
        assert_eq!(a(l, 108).px, 0);
        assert_eq!(a(l, 100).pal, 2);
    }

    #[test]
    fn priorite_index() {
        let mut l = SpriteLine::default();
        l.slots[0] = plein(100, 0x01, true); // sprite 0, palette 1
        l.slots[1] = plein(100, 0x02, false); // palette 2
        l.count = 2;
        let p = a(l, 103);
        assert_eq!((p.px, p.pal), (1, 1)); // l'emplacement 0 est visible
        assert!(p.sprite0);
    }

    #[test]
    fn transparent_laisse_passer() {
        let mut l = SpriteLine::default();
        l.slots[0] = SpriteSlot {
            pat_lo: 0x0F, // colonnes 4-7 seulement
            pat_hi: 0x00,
            attr: 0x01,
            x: 100,
            is_sprite0: true,
            actif: false,
        };
        l.slots[1] = plein(100, 0x23, false); // derriere le fond, palette 3
        l.count = 2;
        let p = a(l, 101); // colonne 1 : emplacement 0 transparent
        assert_eq!((p.px, p.pal, p.behind), (1, 3, true));
        assert!(!p.sprite0); // le sprite 0 n'est pas opaque ici
        assert!(a(l, 105).sprite0);
    }

    // ---------- E21b2 : sprites dans le framebuffer ----------

    /// Image complete : tuile 1 (fond, couleur 1) et tuile 2 (sprite, couleur 1) ; nametable remplie de `nt` ;
    /// sprite 0 = (Y = 49, tuile 2, `attr`, X = `sx`) -> visible lignes 50-57.
    /// palette[0] = $0F, fond couleur 1 = $16, sprite palette 0 couleur 1 = $2A.
    fn image(mask: u8, nt: u8, attr: u8, sx: u8) -> Ppu {
        let mut m = espion();
        for r in 0..8 {
            m.mem[0x10 + r] = 0xFF; // tuile 1
            m.mem[0x20 + r] = 0xFF; // tuile 2
        }
        let mut ppu = ppu_ligne(261);
        ppu.regs.mask = mask;
        ppu.ciram[..960].fill(nt);
        ppu.palette[0] = 0x0F;
        ppu.palette[1] = 0x16;
        ppu.palette[0x11] = 0x2A;
        ppu.oam[0..4].copy_from_slice(&[49, 2, attr, sx]);
        jusqu_a(&mut ppu, &mut m, (240, 0));
        ppu
    }

    fn px(ppu: &Ppu, x: usize, y: usize) -> u16 {
        ppu.frame_buffer()[y * 256 + x]
    }

    #[test]
    fn sprite_devant() {
        let ppu = image(0x1E, 1, 0x00, 100);
        assert_eq!(px(&ppu, 100, 50), 0x2A);
        assert_eq!(px(&ppu, 107, 57), 0x2A);
        assert_eq!(px(&ppu, 108, 50), 0x16); // hors du sprite : fond
        assert_eq!(px(&ppu, 100, 49), 0x16); // ligne 49 : pas encore le sprite
    }

    #[test]
    fn priorite_derriere() {
        let ppu = image(0x1E, 1, 0x20, 100); // derriere + fond opaque -> fond
        assert_eq!(px(&ppu, 100, 50), 0x16);
    }

    #[test]
    fn derriere_fond_transparent() {
        let ppu = image(0x1E, 0, 0x20, 100); // derriere + fond transparent -> sprite
        assert_eq!(px(&ppu, 100, 50), 0x2A);
    }

    #[test]
    fn clip_sprites() {
        let ppu = image(0x1A, 1, 0x00, 0); // mask & 0x04 == 0 : sprites caches pour x < 8
        assert_eq!(px(&ppu, 3, 50), 0x16);
        let ppu = image(0x1E, 1, 0x00, 0);
        assert_eq!(px(&ppu, 3, 50), 0x2A);
    }

    #[test]
    fn sprites_coupes() {
        let ppu = image(0x0A, 1, 0x00, 100); // mask & 0x10 == 0
        assert_eq!(px(&ppu, 100, 50), 0x16);
    }

    // ---------- E21c1 : sprite 0 hit ----------

    /// Joue une image avec `image(...)` en s'arretant a (ligne, point) ; renvoie le bit 6 de $2002.
    fn hit_a(mask: u8, nt: u8, attr: u8, sx: u8, cible: (u16, u16)) -> bool {
        let mut m = espion();
        for r in 0..8 {
            m.mem[0x10 + r] = 0xFF;
            m.mem[0x20 + r] = 0xFF;
        }
        let mut ppu = ppu_ligne(261);
        ppu.regs.mask = mask;
        ppu.ciram[..960].fill(nt);
        ppu.oam[0..4].copy_from_slice(&[49, 2, attr, sx]);
        jusqu_a(&mut ppu, &mut m, cible);
        ppu.cpu_peek_register(2) & 0x40 != 0
    }

    #[test]
    fn hit_basique() {
        // Sprite 0 en X = 100, lignes 50-57 : hit au pixel x = 100 de la ligne 50 (point 101).
        assert!(!hit_a(0x1E, 1, 0x00, 100, (50, 100)));
        assert!(hit_a(0x1E, 1, 0x00, 100, (50, 101)));
        assert!(hit_a(0x1E, 1, 0x00, 100, (200, 0))); // reste pose
    }

    #[test]
    fn hit_meme_derriere() {
        assert!(hit_a(0x1E, 1, 0x20, 100, (51, 0))); // priorite ignoree
    }

    #[test]
    fn pas_de_hit_fond_transparent() {
        assert!(!hit_a(0x1E, 0, 0x00, 100, (239, 0)));
    }

    #[test]
    fn hit_x255() {
        // Sprite en X = 255 : seul le pixel x = 255 est dans l'ecran -> jamais de hit.
        assert!(!hit_a(0x1E, 1, 0x00, 255, (239, 0)));
    }

    #[test]
    fn hit_clip() {
        // Sprite en X = 0 : pixels 0-7. Avec mask & 0x02 == 0 (fond cache a gauche) -> pas de hit.
        assert!(!hit_a(0x1C, 1, 0x00, 0, (239, 0)));
        assert!(hit_a(0x1E, 1, 0x00, 0, (239, 0)));
    }

    #[test]
    fn hit_efface_261() {
        let mut m = espion();
        for r in 0..8 {
            m.mem[0x10 + r] = 0xFF;
            m.mem[0x20 + r] = 0xFF;
        }
        let mut ppu = ppu_ligne(261);
        ppu.regs.mask = 0x1E;
        ppu.ciram[..960].fill(1);
        ppu.oam[0..4].copy_from_slice(&[49, 2, 0, 100]);
        jusqu_a(&mut ppu, &mut m, (240, 0)); // image complete
        jusqu_a(&mut ppu, &mut m, (261, 0));
        assert!(ppu.sprite0_hit);
        jusqu_a(&mut ppu, &mut m, (261, 1));
        assert!(!ppu.sprite0_hit);
    }
}
