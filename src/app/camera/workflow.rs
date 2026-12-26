use super::*;
use std::io::Write;

impl Editor {
    pub(super) fn new(
        ctx: &egui::Context,
        path: PathBuf,
        basis: &Basis,
        photo: Option<&Photo>,
    ) -> Self {
        let mut editor = Self {
            desk: None,
            path,
            basis: basis.clone(),
            step: if photo.is_some() {
                Stage::Review
            } else {
                Stage::Source
            },
            setup: photo.map(|p| p.setup.clone()).unwrap_or_else(|| Setup {
                #[cfg(debug_assertions)]
                source: Source::Simulation,
                #[cfg(not(debug_assertions))]
                source: Source::Webcam,
                area: Surface {
                    mm: basis.bed,
                    top_mm: 0.,
                },
                device: None,
                #[cfg(debug_assertions)]
                scene: Scene {
                    bed: basis.bed,
                    z: 0.,
                    ..Default::default()
                },
            }),
            worker: Slot::default(),
            error: None,
            note: None,
            devices: Vec::new(),
            picture: photo.map(|p| p.image.clone()),
            lens: None,
            plane: photo.map(|p| p.alignment.clone()),
            confirmed: photo.is_some(),
            already_applied: photo.is_some(),
            opacity: photo.map_or(76., |p| p.opacity),
            visible: photo.is_none_or(|p| p.show),
            stored: None,
            remember: false,
            saved: false,
        };
        if photo.is_none() && editor.setup.source.virtualized() {
            editor.request(ctx)
        }
        editor
    }
    pub(super) fn ready_photo(&self) -> Option<Photo> {
        if self.step != Stage::Review
            || self.worker.busy()
            || !self.confirmed
            || self.error.is_some()
        {
            return None;
        }
        let alignment = self.plane.as_ref()?;
        if !alignment.accepted() || alignment.surface() != self.setup.area {
            return None;
        }
        Some(Photo {
            image: self.picture.clone()?,
            alignment: alignment.clone(),
            setup: self.setup.clone(),
            opacity: self.opacity,
            show: self.visible,
        })
    }
    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        if self.worker.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(32))
        }
        let Some(result) = self.worker.poll() else {
            return;
        };
        self.error = None;
        self.note = None;
        match result {
            Err(e) => self.error = Some(e),
            Ok(Output::List(devices)) => self.devices = devices,
            Ok(Output::Picture(photo)) => self.picture = Some(photo),
            Ok(Output::Lens(photo, lens, stored)) => {
                self.picture = Some(photo);
                self.stored = stored.map(|s| *s);
                self.lens = Some(*lens);
            }
            Ok(Output::Aligned(plane)) => {
                if self.lens.is_none() {
                    self.stored = Record::new(&plane).ok();
                }
                self.plane = Some(*plane);
                self.step = Stage::Plane;
            }
            Ok(Output::Printed) => self.note = Some("cam.written"),
            Ok(Output::Saved) => self.saved = true,
            Ok(Output::Forgotten) => {
                self.stored = None;
                self.plane = None;
                self.lens = None;
                self.picture = None;
                self.step = Stage::Source;
                self.note = Some("cam.forgotten");
            }
        }
    }
    fn start(&mut self, work: impl FnOnce(&Stop) -> Result<Output> + Send + 'static) {
        self.note = None;
        self.error = self.worker.start(work).err()
    }
    fn request(&mut self, ctx: &egui::Context) {
        self.picture = None;
        self.confirmed = false;
        self.error = None;
        self.note = None;
        let setup = self.setup.clone();
        let target = self.step == Stage::Lens;
        if target {
            self.lens = None;
            self.plane = None
        }
        let active = if self.step == Stage::Review {
            self.plane.clone()
        } else {
            None
        };
        let key = setup.key(&self.basis);
        let path = self.path.clone();
        let file = if setup.source == Source::File {
            let Some(file) = rfd::FileDialog::new()
                .add_filter("PNG / JPEG", &["png", "jpg", "jpeg"])
                .pick_file()
            else {
                return;
            };
            Some(file)
        } else {
            None
        };
        let ctx = ctx.clone();
        self.start(move |stop| {
            let frame = match setup.source {
                Source::File => input::open(&file.ok_or(Fault::Storage)?, stop)?,
                Source::Webcam => {
                    input::snapshot(setup.device.as_ref().ok_or(Fault::Unavailable)?, stop)?
                }
                #[cfg(debug_assertions)]
                Source::Simulation => {
                    let mut s = setup.scene;
                    s.z = setup.area.top_mm;
                    s.bed = setup.area.mm;
                    if target {
                        s.subject = Subject::Target
                    }
                    s.render(stop)?
                }
            };
            stop.check()?;
            if target {
                let review = LensReview::inspect(&frame, stop)?;
                let saved = key
                    .map(|key| store::get(&path, &key))
                    .transpose()?
                    .flatten();
                return Ok(Output::Lens(
                    Picture::load(&ctx, &frame),
                    Box::new(review),
                    saved.map(Box::new),
                ));
            }
            let image = match active {
                Some(plane) => plane.rectify(&frame, setup.area, stop)?,
                None => frame,
            };
            Ok(Output::Picture(Picture::load(&ctx, &image)))
        })
    }

    pub(super) fn act(&mut self, ctx: &egui::Context, action: Action) {
        if self.worker.busy() {
            return;
        }
        let area = self.setup.area;
        let path = self.path.clone();
        let identity = self.setup.key(&self.basis);
        match action {
            Action::Restart | Action::Change => {
                self.plane = None;
                self.lens = None;
                self.picture = None;
                self.stored = None;
                self.confirmed = false;
                self.error = None;
                self.note = None;
                self.remember = false;
                self.step = Stage::Source;
                if self.setup.source.virtualized() {
                    self.request(ctx)
                }
            }
            Action::Scan => {
                self.devices.clear();
                self.setup.device = None;
                self.start(|s| input::devices(s).map(Output::List))
            }
            Action::Refresh => self.request(ctx),
            Action::Print => {
                let Some(file) = rfd::FileDialog::new()
                    .set_file_name("SparkLine-camera.svg")
                    .add_filter("SVG", &["svg"])
                    .save_file()
                else {
                    return;
                };
                self.start(move |stop| {
                    if !file
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
                    {
                        return Err(Fault::Format);
                    }
                    let svg = target::sheet(area.mm)?;
                    let mut tmp =
                        tempfile::NamedTempFile::new_in(file.parent().ok_or(Fault::Storage)?)
                            .map_err(|_| Fault::Storage)?;
                    tmp.write_all(svg.as_bytes())
                        .and_then(|_| tmp.as_file().sync_all())
                        .map_err(|_| Fault::Storage)?;
                    stop.check()?;
                    tmp.persist(&file).map_err(|_| Fault::Storage)?;
                    Ok(Output::Printed)
                })
            }
            Action::Recall => {
                let Some(key) = identity else { return };
                self.lens = None;
                self.plane = None;
                self.picture = None;
                self.start(move |stop| {
                    let saved = store::get(&path, &key)?.ok_or(Fault::Stale)?;
                    let a = saved.restore(area, saved.size, stop)?;
                    Ok(Output::Aligned(Box::new(a)))
                });
            }
            Action::Forget => {
                let (Some(key), Some(record)) = (identity, self.stored.clone()) else {
                    return;
                };
                self.start(move |stop| {
                    stop.check()?;
                    store::replace(&path, key, Some(&record), None)?;
                    Ok(Output::Forgotten)
                })
            }
            Action::Next => match self.step {
                Stage::Source => {
                    self.step = Stage::Lens;
                    self.picture = None;
                    self.error = None;
                    self.note = None;
                    if self.setup.source.virtualized() {
                        self.request(ctx)
                    }
                }
                Stage::Lens => {
                    if let Some(lens) = self.lens.clone() {
                        self.start(move |_| {
                            Ok(Output::Aligned(Box::new(Alignment::measure(
                                lens.optics,
                                area,
                            )?)))
                        })
                    }
                }
                Stage::Plane => {
                    self.step = Stage::Review;
                    self.error = None;
                    self.note = None;
                    self.confirmed = false;
                    self.picture = None;
                    if self.setup.source.virtualized() {
                        self.request(ctx)
                    }
                }
                Stage::Review => {
                    let Some(photo) = self.ready_photo() else {
                        return;
                    };
                    if let Some(key) = identity {
                        let prev = self.stored.clone();
                        self.start(move |stop| {
                            let record = Record::new(&photo.alignment)?;
                            stop.check()?;
                            store::replace(&path, key, prev.as_ref(), Some(record))?;
                            Ok(Output::Saved)
                        })
                    }
                }
            },
            Action::Back => {
                self.error = None;
                self.note = None;
                self.confirmed = false;
                self.remember = false;
                match self.step {
                    Stage::Plane if self.lens.is_some() => self.step = Stage::Lens,
                    Stage::Review if self.lens.is_some() => {
                        self.step = Stage::Plane;
                        self.picture = None;
                    }
                    _ => self.act(ctx, Action::Restart),
                }
            }
            _ => {}
        }
    }
}
