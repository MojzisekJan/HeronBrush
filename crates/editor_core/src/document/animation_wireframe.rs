//! Shared frame cache for all orthographic animation previews.
use super::*;
use crate::{motion_preview::Motion, view_filters::ViewFilters};
type Edges = Vec<(Vec3d, Vec3d)>;
#[derive(Default)]
pub struct Frame {
    pub plain: Edges,
    pub selected: Edges,
    pub locked: Edges,
    pub peers: HashMap<u32, Edges>,
    pub ghosts: Vec<(bool, u8, Edges)>,
}
impl Frame {
    fn edges(&mut self, selected: bool, locked: bool, peer: Option<u32>) -> &mut Edges {
        if locked {
            &mut self.locked
        } else if selected {
            &mut self.selected
        } else if let Some(peer) = peer {
            self.peers.entry(peer).or_default()
        } else {
            &mut self.plain
        }
    }
}

struct Source {
    edges: Edges,
    start: usize,
    motion: Motion,
    selected: bool,
    locked: bool,
    peer: Option<u32>,
}
#[derive(Default)]
pub(super) struct Cache {
    revision: Option<u64>,
    show_export_hidden: bool,
    sources: Vec<Source>,
    key: Option<(u64, u32, u8, u32, bool, bool)>,
    clock: Option<web_time::Instant>,
    frame: Frame,
}
impl Document {
    pub fn animation_preview_time(&self, playing: bool) -> f64 {
        let mut cache = self.animation_wireframe.borrow_mut();
        if playing {
            cache
                .clock
                .get_or_insert_with(web_time::Instant::now)
                .elapsed()
                .as_secs_f64()
        } else {
            if !self.trigger_preview.active() {
                cache.clock = None;
            }
            0.0
        }
    }

    pub fn animation_wireframe(&self, filters: &ViewFilters) -> Ref<'_, Frame> {
        let playing = filters.animation_frame.is_none() && filters.preview_motion;
        let elapsed = self.animation_preview_time(playing);
        self.animation_wireframe_at(filters, elapsed)
    }

    fn animation_wireframe_at(&self, filters: &ViewFilters, elapsed: f64) -> Ref<'_, Frame> {
        let playing = filters.animation_frame.is_none() && filters.preview_motion;
        let mut cache = self.animation_wireframe.borrow_mut();
        if cache.revision != Some(self.revision())
            || cache.show_export_hidden != filters.show_export_hidden
        {
            let mut motions = self.preview_motions();
            let hidden = self.brushes_hidden_by_tags();
            // Keep drawing order stable. Only animated brushes need a second
            // copy of the edges and a range to update on subsequent frames.
            let mut frame = Frame::default();
            let mut sources = Vec::with_capacity(motions.len());
            node::visit_brushes(&self.tree.world, |id, brush, layer| {
                if !self.node_is_drawn(id, layer) || hidden.contains(&id) {
                    return;
                }
                let selected = self.selection.contains(&id);
                let locked = !self.layer_is_editable(layer);
                let peer = self
                    .peer_selection
                    .iter()
                    .find(|(_, ids)| ids.contains(&id))
                    .map(|(p, _)| *p);
                let target = frame.edges(selected, locked, peer);
                let start = target.len();
                target.extend(filters.visible_edges(brush));
                if let Some(motion) = motions.remove(&id) {
                    let edges = target[start..].to_vec();
                    sources.push(Source {
                        edges,
                        start,
                        motion,
                        selected,
                        locked,
                        peer,
                    });
                }
            });
            cache.sources = sources;
            cache.frame = frame;
            cache.revision = Some(self.revision());
            cache.show_export_hidden = filters.show_export_hidden;
            cache.key = None;
        }
        let key = (
            if playing {
                elapsed.to_bits()
            } else {
                filters.animation_frame.unwrap_or(0) as u64
            },
            filters.animation_fps.max(1),
            if playing || filters.animation_frame.is_none() {
                0
            } else {
                filters.onion_frames.min(4)
            },
            filters.onion_step.max(1),
            playing,
            filters.animation_frame.is_some(),
        );
        if cache.key != Some(key) {
            let now = if playing {
                elapsed
            } else {
                key.0 as f64 / key.1 as f64
            };
            let mut frame = std::mem::take(&mut cache.frame);
            let mut ghosts = 0;
            for source in &cache.sources {
                let target = frame.edges(source.selected, source.locked, source.peer);
                let target = &mut target[source.start..source.start + source.edges.len()];
                if !playing && filters.animation_frame.is_none() {
                    target.copy_from_slice(&source.edges);
                    continue;
                }
                let pose = source.motion.prepare(now, !playing);
                for (out, &(a, b)) in target.iter_mut().zip(&source.edges) {
                    *out = (pose.apply(a, false), pose.apply(b, false));
                }
                if !source.selected || source.locked || key.2 == 0 {
                    continue;
                }
                let track = match &source.motion {
                    Motion::Keyframes { track, .. }
                    | Motion::Playback {
                        authored: track, ..
                    } => track,
                    _ => continue,
                };
                let end = track.keys.last().map_or(0.0, |k| k.time);
                for offset in 1..=key.2 {
                    for past in [true, false] {
                        let time = now
                            + if past { -1.0 } else { 1.0 } * offset as f64 * key.3 as f64
                                / key.1 as f64;
                        if time < 0. || time > end {
                            continue;
                        }
                        let pose = source.motion.prepare(time, true);
                        if ghosts == frame.ghosts.len() {
                            frame.ghosts.push((
                                past,
                                offset,
                                Vec::with_capacity(source.edges.len()),
                            ));
                        }
                        let ghost = &mut frame.ghosts[ghosts];
                        ghost.0 = past;
                        ghost.1 = offset;
                        ghost.2.clear();
                        ghost.2.extend(
                            source
                                .edges
                                .iter()
                                .map(|&(a, b)| (pose.apply(a, false), pose.apply(b, false))),
                        );
                        ghosts += 1;
                    }
                }
            }
            frame.ghosts.truncate(ghosts);
            cache.frame = frame;
            cache.key = Some(key);
        }
        drop(cache);
        Ref::map(self.animation_wireframe.borrow(), |cache| &cache.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuous_preview_loops_and_respects_autoplay_without_a_timeline() {
        let mut d = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &Bbox3d::from_scalars(0.0, 16.0),
            "stone",
        )
        .unwrap();
        d.add_brushes(vec![brush]);
        d.select_all();
        let id = d.create_brush_entity("func_animate").unwrap();
        d.set_entity_property(id, "animation_keys", "0 0 0 0 0 0 0; 2 64 32 16 0 0 0");
        d.set_entity_property(id, "animation_mode", "loop");
        let rest = d.selected_edges().clone();
        let text = d.to_map_text();
        let filters = ViewFilters {
            preview_motion: true,
            onion_frames: 3,
            ..Default::default()
        };
        for time in [1.0, 3.0, 5.0] {
            let frame = d.animation_wireframe_at(&filters, time);
            for ((a, b), (ra, rb)) in frame.selected.iter().zip(&rest) {
                assert_eq!(*a, *ra + Vec3d::new(32.0, 16.0, 8.0));
                assert_eq!(*b, *rb + Vec3d::new(32.0, 16.0, 8.0));
            }
            assert!(frame.ghosts.is_empty());
        }
        assert_eq!(d.to_map_text(), text);
        d.set_entity_property(id, "start_on", "0");
        assert_eq!(d.animation_wireframe_at(&filters, 1.0).selected, rest);
        let manual = ViewFilters {
            animation_frame: Some(30),
            animation_fps: 30,
            ..filters
        };
        assert_ne!(d.animation_wireframe_at(&manual, 1.0).selected, rest);
        d.animation_preview_time(true);
        assert!(d.animation_wireframe.borrow().clock.is_some());
        d.animation_preview_time(false);
        assert!(d.animation_wireframe.borrow().clock.is_none());
    }

    #[test]
    fn only_animated_edges_change_between_scrubbed_frames() {
        let mut d = Document::new(Default::default());
        let brush = |start: f64| {
            map_model::shapes::create_cuboid(
                &Bbox3d::from_scalars(-16384., 16384.),
                &Bbox3d::from_scalars(start, start + 8.),
                "stone",
            )
            .unwrap()
        };
        d.add_brushes(vec![brush(100.)]);
        d.clear_selection();
        d.add_brushes(vec![brush(0.)]);
        let id = d.create_brush_entity("func_animate").unwrap();
        d.set_entity_property(id, "animation_keys", "0 0 0 0 0 0 0; 2 32 0 0 0 0 0");
        d.clear_selection();
        let mut f = ViewFilters {
            animation_frame: Some(0),
            animation_fps: 30,
            ..Default::default()
        };
        let rest = d.animation_wireframe(&f).plain.clone();
        assert_eq!(d.animation_wireframe.borrow().sources.len(), 1);
        f.animation_frame = Some(30);
        let frame = d.animation_wireframe(&f);
        assert_eq!(rest.len(), frame.plain.len());
        assert!(rest.iter().any(|(a, _)| a.x() >= 100.));
        assert!(rest.iter().any(|(a, _)| a.x() < 100.));
        for (&(a, b), &(m, n)) in rest.iter().zip(&frame.plain) {
            let delta = if a.x() >= 100. {
                Vec3d::zero()
            } else {
                Vec3d::new(16., 0., 0.)
            };
            assert_eq!((a + delta, b + delta), (m, n));
        }
    }

    #[test]
    fn wireframe_frames_share_cache_preserve_document_and_follow_selection() {
        let mut d = Document::new(Default::default());
        let bounds = Bbox3d::from_scalars(0.0, 16.0);
        let brush = map_model::shapes::create_cuboid(&d.world_bounds(), &bounds, "stone").unwrap();
        d.add_brushes(vec![brush]);
        d.select_all();
        let id = d.create_brush_entity("func_animate").unwrap();
        d.set_entity_property(id, "animation_keys", "0 0 0 0 0 0 0; 2 64 32 16 0 0 0");
        d.set_entity_property(id, "animation_pivot", "0 0 0");
        let original = d.to_map_text();
        let revision = d.revision();
        let rest = d.selected_edges().clone();
        let mut f = ViewFilters {
            animation_frame: Some(30),
            animation_fps: 30,
            onion_frames: 1,
            onion_step: 15,
            ..Default::default()
        };
        let frame = d.animation_wireframe(&f);
        assert_eq!(frame.selected.len(), rest.len());
        for ((a, b), (ra, rb)) in frame.selected.iter().zip(&rest) {
            assert_eq!(*a, *ra + Vec3d::new(32.0, 16.0, 8.0));
            assert_eq!(*b, *rb + Vec3d::new(32.0, 16.0, 8.0));
        }
        assert_eq!(frame.ghosts.len(), 2);
        let ghost = frame.ghosts[0].2.as_ptr();
        let pointer = frame.selected.as_ptr();
        drop(frame);
        assert_eq!(d.animation_wireframe(&f).selected.as_ptr(), pointer);
        let sources = d.animation_wireframe.borrow().sources.as_ptr();
        f.animation_frame = Some(0);
        let frame = d.animation_wireframe(&f);
        assert_eq!(frame.selected, rest);
        assert_eq!(frame.selected.as_ptr(), pointer);
        assert_eq!(frame.ghosts.len(), 1);
        assert_eq!(frame.ghosts[0].2.as_ptr(), ghost);
        assert!(!frame.ghosts[0].0);
        drop(frame);
        assert_eq!(d.animation_wireframe.borrow().sources.as_ptr(), sources);
        assert_eq!(d.to_map_text(), original);
        assert_eq!(d.revision(), revision);
        d.set_entity_property(id, "animation_keys", "0 0 0 0 0 0 0; 2 0 0 0 0 0 90");
        d.set_entity_property(id, "animation_pivot", "8 8 8");
        f.animation_frame = Some(60);
        let rotated = d.animation_wireframe(&f);
        for ((a, b), (ra, rb)) in rotated.selected.iter().zip(&rest) {
            let expected = |p: Vec3d| Vec3d::new(16.0 - p.y(), p.x(), p.z());
            assert!(vec::length(*a - expected(*ra)) < 1e-8);
            assert!(vec::length(*b - expected(*rb)) < 1e-8);
        }
        assert!(rotated.ghosts.iter().all(|g| g.0));
        drop(rotated);
        d.clear_selection();
        assert!(d.animation_wireframe(&f).selected.is_empty());
        assert!(!d.animation_wireframe(&f).plain.is_empty());
        assert!(d.animation_wireframe(&f).ghosts.is_empty());
        d.select_all();
        d.hide_selection();
        assert!(d.animation_wireframe(&f).selected.is_empty());
        assert!(d.animation_wireframe(&f).plain.is_empty());
    }
}
