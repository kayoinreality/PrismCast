//! Grupos de itens de uma cena (equivalente ao "Grupo" do OBS).
//!
//! Funções puras sobre `Scene`: visibilidade e trava efetivas (item + grupo), criação, desfazer,
//! remoção, renomeação e movimentação de itens entre grupos, além da limpeza de referências órfãs.
//! Compositor, UI e normalização apenas consultam ou chamam estas funções.

use crate::protocol::{Scene, SceneGroup, SceneItem, SourceTransform};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Gera um identificador novo para um grupo.
pub fn new_group_id() -> String {
    format!("grp-{}", Uuid::new_v4())
}

/// Grupo ao qual o item pertence. Referência para grupo inexistente é tratada como sem grupo.
pub fn group_of<'a>(scene: &'a Scene, item: &SceneItem) -> Option<&'a SceneGroup> {
    let gid = item.group_id.as_deref()?;
    scene.groups.iter().find(|g| g.id == gid)
}

/// Visibilidade efetiva: o item precisa estar visível e o seu grupo (se houver) também.
pub fn effective_visible(scene: &Scene, item: &SceneItem) -> bool {
    if !item.visible {
        return false;
    }
    match group_of(scene, item) {
        Some(g) => g.visible,
        None => true,
    }
}

/// Trava efetiva: o item está travado ou o seu grupo está travado.
pub fn effective_locked(scene: &Scene, item: &SceneItem) -> bool {
    if item.locked {
        return true;
    }
    match group_of(scene, item) {
        Some(g) => g.locked,
        None => false,
    }
}

/// Ids dos itens que pertencem ao grupo, na ordem da cena.
pub fn members(scene: &Scene, group_id: &str) -> Vec<String> {
    scene
        .items
        .iter()
        .filter(|i| i.group_id.as_deref() == Some(group_id))
        .map(|i| i.id.clone())
        .collect()
}

pub fn group_mut<'a>(scene: &'a mut Scene, group_id: &str) -> Option<&'a mut SceneGroup> {
    scene.groups.iter_mut().find(|g| g.id == group_id)
}

/// Reordena as camadas (`z_index`) para que os membros fiquem contíguos, na posição em que estava
/// o membro mais alto. Mantém a ordem relativa entre os membros e entre os demais itens.
fn restack(scene: &mut Scene, member_ids: &HashSet<String>, vertical: bool) {
    fn z_of(it: &SceneItem, vertical: bool) -> i32 {
        if vertical {
            it.vertical_transform.z_index
        } else {
            it.transform.z_index
        }
    }
    let is_member: Vec<bool> = scene
        .items
        .iter()
        .map(|i| member_ids.contains(&i.id))
        .collect();
    let mut order: Vec<usize> = (0..scene.items.len()).collect();
    order.sort_by_key(|&i| z_of(&scene.items[i], vertical));
    let Some(top_pos) = order.iter().rposition(|&i| is_member[i]) else {
        return;
    };
    let insert_at = order[..=top_pos].iter().filter(|&&i| !is_member[i]).count();
    let members_order: Vec<usize> = order.iter().copied().filter(|&i| is_member[i]).collect();
    let others: Vec<usize> = order.iter().copied().filter(|&i| !is_member[i]).collect();
    let mut new_order = others[..insert_at].to_vec();
    new_order.extend(members_order);
    new_order.extend_from_slice(&others[insert_at..]);
    for (pos, &i) in new_order.iter().enumerate() {
        let it = &mut scene.items[i];
        if vertical {
            it.vertical_transform.z_index = pos as i32;
        } else {
            it.transform.z_index = pos as i32;
        }
    }
}

/// Cria um grupo com os itens indicados (ids inexistentes são ignorados). Itens que já estavam em
/// outro grupo são transferidos. Devolve o id do grupo criado, ou `None` se nenhum item existe.
pub fn create_group(scene: &mut Scene, item_ids: &[String], name: &str) -> Option<String> {
    let ids: HashSet<String> = scene
        .items
        .iter()
        .filter(|i| item_ids.contains(&i.id))
        .map(|i| i.id.clone())
        .collect();
    if ids.is_empty() {
        return None;
    }
    restack(scene, &ids, false);
    restack(scene, &ids, true);
    let gid = new_group_id();
    for it in scene.items.iter_mut().filter(|i| ids.contains(&i.id)) {
        it.group_id = Some(gid.clone());
    }
    let name = name.trim();
    scene.groups.push(SceneGroup {
        id: gid.clone(),
        name: if name.is_empty() {
            format!("Grupo {}", scene.groups.len() + 1)
        } else {
            name.to_string()
        },
        visible: true,
        locked: false,
        collapsed: false,
    });
    Some(gid)
}

/// Desfaz o grupo: os itens permanecem nas mesmas posições e o grupo é removido.
pub fn ungroup(scene: &mut Scene, group_id: &str) {
    for it in scene
        .items
        .iter_mut()
        .filter(|i| i.group_id.as_deref() == Some(group_id))
    {
        it.group_id = None;
    }
    scene.groups.retain(|g| g.id != group_id);
}

/// Remove o grupo. Com `delete_members`, os itens do grupo também são removidos; senão, só desagrupa.
pub fn delete_group(scene: &mut Scene, group_id: &str, delete_members: bool) {
    if delete_members {
        scene
            .items
            .retain(|i| i.group_id.as_deref() != Some(group_id));
        scene.groups.retain(|g| g.id != group_id);
    } else {
        ungroup(scene, group_id);
    }
}

/// Renomeia o grupo. Nome vazio ou grupo inexistente não altera nada e devolve `false`.
pub fn rename_group(scene: &mut Scene, group_id: &str, name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    match group_mut(scene, group_id) {
        Some(g) => {
            g.name = name.to_string();
            true
        }
        None => false,
    }
}

/// Coloca o item dentro de `group` ou, com `None`, tira-o do grupo atual.
/// Devolve `false` se o item ou o grupo de destino não existir.
pub fn set_item_group(scene: &mut Scene, item_id: &str, group: Option<&str>) -> bool {
    if let Some(g) = group {
        if !scene.groups.iter().any(|sg| sg.id == g) {
            return false;
        }
    }
    match scene.items.iter_mut().find(|i| i.id == item_id) {
        Some(it) => {
            it.group_id = group.map(str::to_string);
            true
        }
        None => false,
    }
}

/// Gera ids novos para os grupos (útil ao duplicar uma cena) e reaponta os itens para eles.
pub fn remap_for_duplicate(scene: &mut Scene) {
    let mut map: HashMap<String, String> = HashMap::new();
    for g in &mut scene.groups {
        let fresh = new_group_id();
        map.insert(g.id.clone(), fresh.clone());
        g.id = fresh;
    }
    for it in &mut scene.items {
        it.group_id = it.group_id.as_ref().and_then(|old| map.get(old).cloned());
    }
}

/// Remove referências `group_id` para grupos inexistentes. Devolve `true` se algo mudou.
pub fn clean_dangling(scene: &mut Scene) -> bool {
    let known: HashSet<String> = scene.groups.iter().map(|g| g.id.clone()).collect();
    let mut changed = false;
    for it in &mut scene.items {
        if let Some(gid) = &it.group_id {
            if !known.contains(gid) {
                it.group_id = None;
                changed = true;
            }
        }
    }
    changed
}

/// Caixa envolvente de um conjunto de itens, em coordenadas normalizadas do palco (0..1).
/// Não gira: é o retângulo alinhado aos eixos da tela que contém os cantos já girados dos membros.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Bounds {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// Gira `p` em torno de `c` (coordenadas normalizadas) pelo ângulo em graus, sentido horário na
/// tela. `aspect` é a proporção largura/altura do palco em pixels: sem ela, a rotação ficaria
/// achatada, pois x e y têm escalas diferentes.
fn rotate_norm(p: (f32, f32), c: (f32, f32), deg: f32, aspect: f32) -> (f32, f32) {
    let (s, co) = deg.to_radians().sin_cos();
    // Trabalha em unidades de altura: x multiplicado pela proporção.
    let dx = (p.0 - c.0) * aspect;
    let dy = p.1 - c.1;
    ((dx * co - dy * s) / aspect + c.0, dx * s + dy * co + c.1)
}

/// Rotação de um item em graus, sempre finita e em `0..360`.
fn rotation_norm(tf: &SourceTransform) -> f32 {
    if tf.rotation_deg.is_finite() {
        tf.rotation_deg.rem_euclid(360.0)
    } else {
        0.0
    }
}

/// Caixa envolvente dos itens (cantos já girados). `None` se não houver itens.
pub fn group_bounds<'a>(
    members: impl Iterator<Item = &'a SourceTransform>,
    aspect: f32,
) -> Option<Bounds> {
    let aspect = aspect.max(1e-3);
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut any = false;
    for tf in members {
        any = true;
        let c = (tf.x + tf.width * 0.5, tf.y + tf.height * 0.5);
        let (hw, hh) = (tf.width * 0.5, tf.height * 0.5);
        let deg = rotation_norm(tf);
        for (ox, oy) in [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)] {
            let (px, py) = rotate_norm((c.0 + ox, c.1 + oy), c, deg, aspect);
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
    }
    any.then_some(Bounds {
        x: min_x,
        y: min_y,
        w: max_x - min_x,
        h: max_y - min_y,
    })
}

/// Leva os membros da caixa `from` para a caixa `to` (escala e translação, sem rotação).
/// Cada centro é mapeado por afinidade e tamanho e posição são escalados: o canto superior
/// esquerdo de `from` vai para o de `to`. Membros mantêm a própria rotação.
pub fn fit_group_to_box(
    members: &[SourceTransform],
    from: Bounds,
    to: Bounds,
) -> Vec<SourceTransform> {
    let sx = if from.w > 1e-6 { to.w / from.w } else { 1.0 };
    let sy = if from.h > 1e-6 { to.h / from.h } else { 1.0 };
    members
        .iter()
        .map(|tf| {
            let c = (tf.x + tf.width * 0.5, tf.y + tf.height * 0.5);
            let nc = (to.x + (c.0 - from.x) * sx, to.y + (c.1 - from.y) * sy);
            let (nw, nh) = (tf.width * sx, tf.height * sy);
            let mut next = tf.clone();
            next.width = nw;
            next.height = nh;
            next.x = nc.0 - nw * 0.5;
            next.y = nc.1 - nh * 0.5;
            next
        })
        .collect()
}

/// Gira um membro em torno de `center` (normalizado) por `delta_deg`, somando o ângulo à própria
/// rotação. `aspect` é largura/altura do palco em pixels.
pub fn rotate_member_about(
    tf: &SourceTransform,
    center: (f32, f32),
    delta_deg: f32,
    aspect: f32,
) -> SourceTransform {
    let aspect = aspect.max(1e-3);
    let c = (tf.x + tf.width * 0.5, tf.y + tf.height * 0.5);
    let nc = rotate_norm(c, center, delta_deg, aspect);
    let mut next = tf.clone();
    next.x = nc.0 - tf.width * 0.5;
    next.y = nc.1 - tf.height * 0.5;
    next.rotation_deg = (rotation_norm(tf) + delta_deg).rem_euclid(360.0);
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{SourceTransform, SourceType};

    fn item(id: &str, z: i32) -> SceneItem {
        SceneItem {
            id: id.to_string(),
            source_id: format!("src-{id}"),
            name: id.to_string(),
            source_type: SourceType::ColorSource,
            visible: true,
            locked: false,
            transform: SourceTransform {
                z_index: z,
                ..Default::default()
            },
            vertical_transform: SourceTransform {
                z_index: z,
                ..Default::default()
            },
            show_on_horizontal: true,
            show_on_vertical: true,
            ..Default::default()
        }
    }

    fn scene_with(items: Vec<SceneItem>) -> Scene {
        Scene {
            id: "s".into(),
            name: "Cena".into(),
            items,
            ..Default::default()
        }
    }

    fn ids(sc: &Scene) -> Vec<String> {
        let mut v: Vec<&SceneItem> = sc.items.iter().collect();
        v.sort_by_key(|i| i.transform.z_index);
        v.iter().map(|i| i.id.clone()).collect()
    }

    #[test]
    fn effective_visibility_and_lock_combine_item_and_group() {
        let mut sc = scene_with(vec![item("a", 0), item("b", 1)]);
        let gid = create_group(&mut sc, &["a".into()], "G").unwrap();
        assert!(effective_visible(&sc, &sc.items[0]));
        group_mut(&mut sc, &gid).unwrap().visible = false;
        assert!(!effective_visible(&sc, &sc.items[0]));
        assert!(effective_visible(&sc, &sc.items[1]));
        group_mut(&mut sc, &gid).unwrap().locked = true;
        assert!(effective_locked(&sc, &sc.items[0]));
        assert!(!effective_locked(&sc, &sc.items[1]));
    }

    #[test]
    fn dangling_group_is_treated_as_ungrouped_and_cleaned() {
        let mut sc = scene_with(vec![item("a", 0)]);
        sc.items[0].group_id = Some("fantasma".into());
        assert!(group_of(&sc, &sc.items[0]).is_none());
        assert!(effective_visible(&sc, &sc.items[0]));
        assert!(clean_dangling(&mut sc));
        assert!(sc.items[0].group_id.is_none());
        assert!(!clean_dangling(&mut sc));
    }

    #[test]
    fn create_group_keeps_relative_order_and_sits_at_topmost_member() {
        // Ordem de trás para frente: a(0) b(1) c(2) d(3). Grupo com a e c.
        let mut sc = scene_with(vec![item("a", 0), item("b", 1), item("c", 2), item("d", 3)]);
        let gid = create_group(&mut sc, &["c".into(), "a".into()], "").unwrap();
        // Topo do grupo era c (pos 2); antes dele sobra só b. Resultado: b, a, c, d.
        assert_eq!(ids(&sc), vec!["b", "a", "c", "d"]);
        assert_eq!(members(&sc, &gid), vec!["a", "c"]);
        assert_eq!(sc.groups[0].name, "Grupo 1");
    }

    #[test]
    fn create_group_with_no_existing_items_returns_none() {
        let mut sc = scene_with(vec![item("a", 0)]);
        assert!(create_group(&mut sc, &["zzz".into()], "X").is_none());
        assert!(sc.groups.is_empty());
    }

    #[test]
    fn ungroup_keeps_positions_and_removes_group() {
        let mut sc = scene_with(vec![item("a", 0), item("b", 1)]);
        let gid = create_group(&mut sc, &["a".into(), "b".into()], "G").unwrap();
        let before = ids(&sc);
        ungroup(&mut sc, &gid);
        assert!(sc.groups.is_empty());
        assert!(sc.items.iter().all(|i| i.group_id.is_none()));
        assert_eq!(ids(&sc), before);
    }

    #[test]
    fn delete_group_either_removes_members_or_only_ungroups() {
        let mut sc = scene_with(vec![item("a", 0), item("b", 1), item("c", 2)]);
        let g1 = create_group(&mut sc, &["a".into(), "b".into()], "G1").unwrap();
        delete_group(&mut sc, &g1, false);
        assert_eq!(sc.items.len(), 3);
        assert!(sc.groups.is_empty());

        let g2 = create_group(&mut sc, &["a".into(), "b".into()], "G2").unwrap();
        delete_group(&mut sc, &g2, true);
        assert_eq!(ids(&sc), vec!["c"]);
        assert!(sc.groups.is_empty());
    }

    #[test]
    fn move_item_into_and_out_of_group_validates_target() {
        let mut sc = scene_with(vec![item("a", 0), item("b", 1)]);
        let gid = create_group(&mut sc, &["a".into()], "G").unwrap();
        assert!(set_item_group(&mut sc, "b", Some(&gid)));
        assert_eq!(members(&sc, &gid), vec!["a", "b"]);
        assert!(!set_item_group(&mut sc, "b", Some("nao-existe")));
        assert!(!set_item_group(&mut sc, "inexistente", None));
        assert!(set_item_group(&mut sc, "b", None));
        assert_eq!(members(&sc, &gid), vec!["a"]);
    }

    #[test]
    fn rename_rejects_blank_names() {
        let mut sc = scene_with(vec![item("a", 0)]);
        let gid = create_group(&mut sc, &["a".into()], "G").unwrap();
        assert!(!rename_group(&mut sc, &gid, "   "));
        assert!(rename_group(&mut sc, &gid, "  Topo  "));
        assert_eq!(sc.groups[0].name, "Topo");
    }

    #[test]
    fn duplicate_remaps_group_ids_and_members() {
        let mut sc = scene_with(vec![item("a", 0), item("b", 1)]);
        let gid = create_group(&mut sc, &["a".into()], "G").unwrap();
        let mut copy = sc.clone();
        remap_for_duplicate(&mut copy);
        assert_ne!(copy.groups[0].id, gid);
        assert_eq!(
            copy.items[0].group_id.as_deref(),
            Some(copy.groups[0].id.as_str())
        );
        assert!(copy.items[1].group_id.is_none());
        // A cena original continua intacta.
        assert_eq!(sc.items[0].group_id.as_deref(), Some(gid.as_str()));
    }

    fn tf_at(x: f32, y: f32, w: f32, h: f32) -> SourceTransform {
        SourceTransform {
            x,
            y,
            width: w,
            height: h,
            ..Default::default()
        }
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn group_bounds_covers_all_members() {
        let items = [tf_at(0.1, 0.2, 0.2, 0.2), tf_at(0.5, 0.4, 0.1, 0.3)];
        let b = group_bounds(items.iter(), 16.0 / 9.0).unwrap();
        assert!(approx(b.x, 0.1) && approx(b.y, 0.2));
        assert!(approx(b.w, 0.5) && approx(b.h, 0.5));
        assert!(group_bounds(std::iter::empty(), 1.0).is_none());
    }

    #[test]
    fn scale_about_anchor_keeps_top_left_fixed() {
        // Caixa de (0.2, 0.2) a (0.6, 0.6) esticada para (0.2, 0.2) a (1.0, 1.0): escala 2.
        let from = Bounds {
            x: 0.2,
            y: 0.2,
            w: 0.4,
            h: 0.4,
        };
        let to = Bounds {
            x: 0.2,
            y: 0.2,
            w: 0.8,
            h: 0.8,
        };
        let out = fit_group_to_box(&[tf_at(0.2, 0.2, 0.1, 0.1)], from, to);
        assert!(approx(out[0].x, 0.2) && approx(out[0].y, 0.2));
        assert!(approx(out[0].width, 0.2) && approx(out[0].height, 0.2));
        // O centro (0.25, 0.25) passa a 0.2 + 0.05 * 2 = 0.3.
        assert!(approx(out[0].x + out[0].width * 0.5, 0.3));
    }

    #[test]
    fn rotate_about_center_moves_members_and_adds_delta() {
        // Membro à direita do centro (0.5, 0.5); girar 90° no sentido horário leva para baixo.
        let tf = tf_at(0.7 - 0.05, 0.5 - 0.05, 0.1, 0.1);
        let out = rotate_member_about(&tf, (0.5, 0.5), 90.0, 1.0);
        assert!(approx(out.x + out.width * 0.5, 0.5));
        assert!(approx(out.y + out.height * 0.5, 0.7));
        assert!(approx(out.rotation_deg, 90.0));
        // Com proporção 2:1 a distância em pixels é a mesma: dx = 0.2 vira 0.4 em altura.
        let out = rotate_member_about(&tf, (0.5, 0.5), 90.0, 2.0);
        assert!(approx(out.x + out.width * 0.5, 0.5));
        assert!(approx(out.y + out.height * 0.5, 0.9));
    }

    #[test]
    fn rotation_preserves_distance_to_group_center_in_pixels() {
        let aspect = 16.0 / 9.0;
        let tf = tf_at(0.6, 0.3, 0.1, 0.1);
        let c = (0.5, 0.5);
        let before = ((0.65f32 - c.0) * aspect).hypot(0.35 - c.1);
        let out = rotate_member_about(&tf, c, 37.0, aspect);
        let (cx, cy) = (out.x + 0.05, out.y + 0.05);
        let after = ((cx - c.0) * aspect).hypot(cy - c.1);
        assert!(approx(before, after));
    }
}
