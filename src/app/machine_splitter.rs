//! Presentation-only Preparation/Machine split, published through panel preferences.
use super::*;

const ID: &str = "preparation-machine-splitter";

#[derive(Clone, Copy)]
struct Drag {
    origin_y: f32,
    original_height: f32,
    height: f32,
}

pub(super) fn cancel_on_escape(ctx: &egui::Context) -> bool {
    let active = ctx
        .data_mut(|data| data.get_temp::<Drag>(egui::Id::new(ID)))
        .is_some();
    if active && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        ctx.data_mut(|data| data.remove::<Drag>(egui::Id::new(ID)));
        return true;
    }
    false
}

impl Studio {
    pub(super) fn preparation_height(
        &self,
        ctx: &egui::Context,
        automatic: f32,
        minimum: f32,
        maximum: f32,
    ) -> f32 {
        if ctx.input(|input| {
            !input.focused || (!input.pointer.primary_down() && !input.pointer.any_released())
        }) {
            ctx.data_mut(|data| data.remove::<Drag>(egui::Id::new(ID)));
        }
        ctx.data_mut(|data| data.get_temp::<Drag>(egui::Id::new(ID)))
            .map(|drag| drag.height)
            .or(self.preferences.panels.preparation_height)
            .unwrap_or(automatic)
            .clamp(minimum, maximum)
    }

    pub(super) fn preparation_resize_handle(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        height: f32,
        minimum: f32,
        maximum: f32,
    ) {
        let rect = Rect::from_min_size(
            ui.next_widget_position(),
            Vec2::new(ui.available_width(), 8.),
        );
        // Consume exactly the existing gap, without an extra item-spacing row.
        ui.add_space(8.);
        let response = ui
            .interact(rect, egui::Id::new(ID), egui::Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let label = localization::text(ctx, "panels.preparation_resize");
        response.widget_info(|| egui::WidgetInfo::slider(true, f64::from(height), &label));
        let stroke = if response.hovered() || response.dragged() {
            super::ui::TOOL_BLUE
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke.color
        };
        ui.painter().hline(
            rect.x_range(),
            rect.center().y,
            egui::Stroke::new(1., stroke),
        );
        ui.painter().rect_filled(
            Rect::from_center_size(rect.center(), Vec2::new(30., 3.)),
            2.,
            stroke,
        );
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        if response.has_focus() {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
        }
        let mut drag = ctx.data_mut(|data| data.get_temp::<Drag>(egui::Id::new(ID)));
        if response.drag_started() {
            if let Some(origin) = ui.input(|input| input.pointer.press_origin()) {
                drag = Some(Drag {
                    origin_y: origin.y,
                    original_height: height,
                    height,
                });
            }
        }
        let pointer = if response.drag_stopped() {
            // Hover can move again before this frame is drawn. The release event
            // owns the committed height, as it owns committed drawing geometry.
            ui.input(|input| {
                input.events.iter().rev().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        ..
                    } => Some(*pos),
                    _ => None,
                })
            })
        } else {
            response.interact_pointer_pos()
        };
        if response.dragged() || response.drag_stopped() {
            if let (Some(state), Some(pointer)) = (&mut drag, pointer) {
                state.height =
                    (state.original_height + pointer.y - state.origin_y).clamp(minimum, maximum);
            }
        }
        if let Some(state) = drag {
            if response.drag_stopped() {
                ctx.data_mut(|data| data.remove::<Drag>(egui::Id::new(ID)));
                if ctx.input(|input| input.focused) {
                    self.change_view_preference(
                        ctx,
                        super::view_preferences::ViewPreference::PreparationHeight(Some(
                            state.height,
                        )),
                    );
                }
            } else {
                ctx.data_mut(|data| data.insert_temp(egui::Id::new(ID), state));
            }
            ctx.request_repaint();
        }
        let key = response.has_focus().then(|| ui.input_mut(|input| {
            for key in [Key::ArrowUp, Key::ArrowDown, Key::Home] {
                let discrete = input.events.iter().any(|event| matches!(event, egui::Event::Key { key: pressed, pressed: true, repeat: false, .. } if *pressed == key));
                if discrete && input.consume_key(egui::Modifiers::NONE, key) { return Some(key); }
            }
            None
        })).flatten();
        if response.double_clicked() || key == Some(Key::Home) {
            ctx.data_mut(|data| data.remove::<Drag>(egui::Id::new(ID)));
            self.change_view_preference(
                ctx,
                super::view_preferences::ViewPreference::PreparationHeight(None),
            );
        } else if let Some(key) = key {
            let delta = if key == Key::ArrowUp { -10. } else { 10. };
            self.change_view_preference(
                ctx,
                super::view_preferences::ViewPreference::PreparationHeight(Some(
                    (height + delta).clamp(minimum, maximum),
                )),
            );
        }
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("preparation-splitter-test"),
                (rect, height, minimum, maximum),
            )
        });
        response.on_hover_text(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        app: Studio,
        ctx: egui::Context,
        _directory: tempfile::TempDir,
        time: f64,
    }
    impl Fixture {
        fn new() -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            super::super::typography::configure(&ctx);
            let mut app = Studio::initialize(&ctx, false, None);
            let directory = tempfile::tempdir().unwrap();
            app.preferences_path = directory.path().join("preferences.json");
            let mut f = Self {
                app,
                ctx,
                _directory: directory,
                time: 0.,
            };
            for _ in 0..4 {
                f.frame(vec![], 1017., true);
            }
            f
        }
        fn frame(&mut self, events: Vec<egui::Event>, height: f32, focused: bool) {
            self.time += 0.05;
            let _ = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., height))),
                    events,
                    focused,
                    time: Some(self.time),
                    ..Default::default()
                },
                |ctx| {
                    self.app.shortcuts(ctx);
                    self.app.workspace(ctx);
                },
            );
        }
        fn geometry(&self) -> (Rect, f32, f32, f32) {
            self.ctx
                .data_mut(|d| d.get_temp(egui::Id::new("preparation-splitter-test")))
                .unwrap()
        }
        fn begin(&mut self, delta: f32) -> Pos2 {
            let start = self.geometry().0.center();
            self.frame(
                vec![egui::Event::PointerMoved(start), pointer(start, true)],
                1017.,
                true,
            );
            let end = start + Vec2::new(0., delta);
            self.frame(vec![egui::Event::PointerMoved(end)], 1017., true);
            self.frame(vec![], 1017., true);
            end
        }
        fn release(&mut self, end: Pos2) {
            self.frame(vec![pointer(end, false)], 1017., true);
            self.frame(vec![], 1017., true);
        }
    }
    fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn key(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn splitter477_drag_saves_only_on_release_and_restores_across_window_sizes() {
        let mut f = Fixture::new();
        let before = f.app.doc.clone();
        let initial = f.geometry().1;
        let end = f.begin(80.);
        assert!(f.geometry().1 > initial + 70.);
        assert!(f.app.preferences.panels.preparation_height.is_none());
        assert!(!f.app.preferences_path.exists());
        f.release(end);
        let saved = f.app.preferences.panels.preparation_height.unwrap();
        assert!((saved - initial - 80.).abs() < 0.1);
        let disk: crate::preferences::Preferences =
            serde_json::from_slice(&std::fs::read(&f.app.preferences_path).unwrap()).unwrap();
        assert_eq!(disk.panels.preparation_height, Some(saved));
        let splitter = egui::Id::new("preparation-splitter-test");
        f.ctx
            .data_mut(|d| d.remove::<(Rect, f32, f32, f32)>(splitter));
        for _ in 0..3 {
            f.frame(vec![], 700., true);
        }
        assert!(f
            .ctx
            .data(|d| d.get_temp::<(Rect, f32, f32, f32)>(splitter).is_none()));
        for _ in 0..3 {
            f.frame(vec![], 768., true);
        }
        assert!(f.geometry().1 < saved);
        assert_eq!(f.app.preferences.panels.preparation_height, Some(saved));
        for _ in 0..3 {
            f.frame(vec![], 1017., true);
        }
        assert!((f.geometry().1 - saved).abs() < 0.1);
        let end = f.begin(-2000.);
        f.release(end);
        assert_eq!(f.geometry().1, f.geometry().2);
        assert_eq!(f.app.doc, before);
        assert!(f.app.history.undo.is_empty());
        assert!(!f.app.dirty());
        assert!(!f.app.daily_machine_connected());
        assert!(!f.app.machine_busy());
    }

    #[test]
    fn splitter477_escape_focus_loss_and_failed_store_preserve_prior_height() {
        for mode in [0, 1, 2] {
            let mut f = Fixture::new();
            let before = f.app.doc.clone();
            if mode == 2 {
                let blocker = f._directory.path().join("blocked");
                std::fs::write(&blocker, b"preserved").unwrap();
                f.app.preferences_path = blocker.join("preferences.json");
            }
            let end = f.begin(80.);
            if mode == 0 {
                f.frame(vec![key(Key::Escape)], 1017., true);
                f.release(end);
            } else if mode == 1 {
                f.frame(vec![egui::Event::WindowFocused(false)], 1017., false);
                f.frame(
                    vec![pointer(end, false), egui::Event::WindowFocused(true)],
                    1017.,
                    true,
                );
            } else {
                f.release(end);
            }
            assert!(f.app.preferences.panels.preparation_height.is_none());
            assert!(!f.app.preferences_path.exists());
            assert_eq!(f.app.quick_view_error.is_some(), mode == 2);
            assert_eq!(f.app.doc, before);
            assert!(f.app.history.undo.is_empty());
        }
    }

    #[test]
    fn splitter477_bounds_and_keyboard_reset_keep_five_rows_and_primary_actions() {
        let mut f = Fixture::new();
        let end = f.begin(2000.);
        f.release(end);
        assert_eq!(f.geometry().1, f.geometry().3);
        let table = f
            .ctx
            .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("layer-table-five-473")))
            .unwrap();
        assert!(table.height() >= 172.);
        let actions = f
            .ctx
            .data_mut(|d| d.get_temp::<[Rect; 3]>(egui::Id::new("processing-actions-467")))
            .unwrap();
        assert!(actions
            .iter()
            .all(|r| f.ctx.screen_rect().contains_rect(*r)));
        f.frame(vec![key(Key::Home)], 1017., true);
        f.frame(vec![], 1017., true);
        assert!(f.app.preferences.panels.preparation_height.is_none());
        f.frame(vec![key(Key::ArrowDown)], 1017., true);
        f.frame(vec![], 1017., true);
        assert!(f.app.preferences.panels.preparation_height.is_some());
        let p = f.geometry().0.center();
        for _ in 0..2 {
            f.frame(
                vec![egui::Event::PointerMoved(p), pointer(p, true)],
                1017.,
                true,
            );
            f.frame(vec![pointer(p, false)], 1017., true);
        }
        assert!(f.app.preferences.panels.preparation_height.is_none());
    }
    #[test]
    fn splitter477_optional_preferences_load_old_files_and_reject_invalid_heights() {
        let mut p = crate::preferences::Preferences::default();
        let old = serde_json::to_vec(&p).unwrap();
        assert!(!String::from_utf8_lossy(&old).contains("preparation_height"));
        let loaded: crate::preferences::Preferences = serde_json::from_slice(&old).unwrap();
        assert_eq!(loaded.panels.preparation_height, None);
        for height in [f32::NAN, f32::INFINITY, -1., 2001.] {
            p.panels.preparation_height = Some(height);
            assert!(p.validate().is_err());
        }
        p.panels.preparation_height = Some(350.);
        p.validate().unwrap();
        let loaded: crate::preferences::Preferences =
            serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(loaded.panels.preparation_height, Some(350.));
    }

    #[test]
    fn splitter477_release_keeps_its_position_when_pointer_returns_in_the_same_frame() {
        let mut f = Fixture::new();
        let initial = f.geometry().1;
        let start = f.geometry().0.center();
        let end = f.begin(80.);
        f.frame(
            vec![
                pointer(end, false),
                egui::Event::PointerMoved(start - Vec2::new(0., 80.)),
            ],
            1017.,
            true,
        );
        f.frame(vec![], 1017., true);
        assert!((f.app.preferences.panels.preparation_height.unwrap() - initial - 80.).abs() < 0.1);
    }

    #[test]
    fn splitter477_arrow_adjustments_keep_focus_for_the_next_adjustment() {
        let mut f = Fixture::new();
        let end = f.begin(40.);
        f.release(end);
        let initial = f.geometry().1;
        for (index, key_down) in [Key::ArrowDown, Key::ArrowDown, Key::ArrowUp]
            .into_iter()
            .enumerate()
        {
            let released = egui::Event::Key {
                key: key_down,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            f.frame(vec![released], 1017., true);
            f.frame(vec![key(key_down)], 1017., true);
            f.frame(vec![], 1017., true);
            let delta = if index == 1 { 20. } else { 10. };
            assert!((f.geometry().1 - initial - delta).abs() < 0.1);
            assert_eq!(
                f.ctx.memory(|memory| memory.focused()),
                Some(egui::Id::new(ID))
            );
        }
    }
}
