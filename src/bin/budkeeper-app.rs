//! Desktop window. A client of the background service: it draws whatever the
//! service reports and knows nothing about brands or Bluetooth.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use budkeeper::daemon::ApiProxy;
use budkeeper::gaia::{NoiseMode, STRENGTHS, Status, WIND_LABELS};
use budkeeper::presets::Presets;
use futures::StreamExt;
use gtk::glib;

const APP_ID: &str = "io.github.fagostini.Budkeeper";
/// Dragging a slider sends one change once it rests this long.
const DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
enum Control {
    NoiseMode,
    Strength,
    Anc,
    Transparency,
    Adaptive,
    Wind,
    Touch,
    Eq,
}

struct Ui {
    service: ApiProxy<'static>,
    /// What the service last reported, or why there is nothing to show.
    state: RefCell<Result<Vec<Status>, String>>,
    /// Set while `show` moves widgets, so that doesn't count as the user doing it.
    showing: Cell<bool>,
    /// Edits not finished yet. Meanwhile `show` waits, or it would fight the user's drag.
    edits: Cell<u32>,
    /// Latest edit per control; older ones are dropped.
    latest: [Cell<u32>; Control::Eq as usize + 1],

    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    device: adw::PreferencesGroup,
    battery: gtk::Label,
    touch: adw::SwitchRow,
    /// Replaces the other noise controls on models where they are one choice.
    noise_mode: adw::ComboRow,
    strength: adw::ComboRow,
    anc: adw::SwitchRow,
    transparency_row: adw::ActionRow,
    transparency: gtk::Scale,
    adaptive: adw::SwitchRow,
    wind: adw::ComboRow,
    eq_group: adw::PreferencesGroup,
    /// "Custom", then the saved presets in `preset_names`.
    preset: adw::ComboRow,
    preset_names: RefCell<Vec<String>>,
    delete_preset: gtk::Button,
    eq: RefCell<Vec<(adw::ActionRow, gtk::Scale)>>,
    eq_range: Cell<(f32, f32)>,
}

fn slider_row(title: &str, min: f64, max: f64, step: f64) -> (adw::ActionRow, gtk::Scale) {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Left);
    scale.set_hexpand(true);
    scale.set_width_request(220);
    scale.update_property(&[gtk::accessible::Property::Label(title)]);
    // Otherwise scrolling the page changes whichever slider is under the pointer.
    for controller in scale.observe_controllers().iter::<glib::Object>().flatten() {
        if let Some(scroll) = controller.downcast_ref::<gtk::EventControllerScroll>() {
            scroll.set_propagation_phase(gtk::PropagationPhase::None);
        }
    }
    let row = adw::ActionRow::builder().title(title).build();
    row.add_suffix(&scale);
    (row, scale)
}

impl Ui {
    fn new(
        app: &adw::Application,
        service: ApiProxy<'static>,
    ) -> (Rc<Self>, adw::ApplicationWindow) {
        let battery = gtk::Label::new(None);
        let battery_row = adw::ActionRow::builder().title("Battery").build();
        battery_row.add_suffix(&battery);
        let device = adw::PreferencesGroup::new();
        device.add(&battery_row);
        let touch = adw::SwitchRow::builder().title("Touch controls").build();
        device.add(&touch);

        let noise_mode = adw::ComboRow::builder()
            .title("Mode")
            .model(&gtk::StringList::new(&NoiseMode::ALL.map(NoiseMode::label)))
            .build();
        let strength = adw::ComboRow::builder()
            .title("Transparency strength")
            .model(&gtk::StringList::new(&STRENGTHS.map(|(label, _)| label)))
            .build();
        let anc = adw::SwitchRow::builder().title("Noise cancelling").build();
        let (transparency_row, transparency) = slider_row("Transparency", 0.0, 100.0, 1.0);
        transparency.set_digits(0);
        transparency.set_format_value_func(|_, value| format!("{value:.0}%"));
        let noise = adw::PreferencesGroup::builder()
            .title("Noise control")
            .build();
        let adaptive = adw::SwitchRow::builder()
            .title("Adaptive")
            .subtitle("Turns transparency off")
            .build();
        let wind = adw::ComboRow::builder()
            .title("Anti-wind")
            .model(&gtk::StringList::new(&WIND_LABELS))
            .build();
        noise.add(&noise_mode);
        noise.add(&strength);
        noise.add(&anc);
        noise.add(&adaptive);
        noise.add(&transparency_row);
        noise.add(&wind);

        let reset = gtk::Button::builder()
            .label("Reset")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let eq_group = adw::PreferencesGroup::builder()
            .title("Equalizer")
            .description("Lowest to highest frequency")
            .header_suffix(&reset)
            .build();

        let icon_button = |icon: &str, tooltip: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tooltip)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build()
        };
        let save_preset = icon_button("document-save-symbolic", "Save as preset");
        let delete_preset = icon_button("user-trash-symbolic", "Delete preset");
        let preset = adw::ComboRow::builder().title("Preset").build();
        preset.add_suffix(&save_preset);
        preset.add_suffix(&delete_preset);
        eq_group.add(&preset);

        let page = adw::PreferencesPage::new();
        page.add(&device);
        page.add(&noise);
        page.add(&eq_group);
        let empty = adw::StatusPage::builder()
            .icon_name("audio-headphones-symbolic")
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&page, Some("device"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let layout = adw::ToolbarView::new();
        layout.add_top_bar(&adw::HeaderBar::new());
        layout.set_content(Some(&toasts));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Budkeeper")
            .default_width(460)
            .default_height(920)
            .content(&layout)
            .build();

        let ui = Rc::new(Self {
            service,
            state: RefCell::new(Ok(Vec::new())),
            showing: Cell::new(false),
            edits: Cell::new(0),
            latest: Default::default(),
            toasts,
            stack,
            empty,
            device,
            battery,
            touch,
            noise_mode,
            strength,
            anc,
            transparency_row,
            transparency,
            adaptive,
            wind,
            eq_group,
            preset,
            preset_names: RefCell::default(),
            delete_preset,
            eq: RefCell::default(),
            eq_range: Cell::default(),
        });
        let on_edit = |control| {
            let ui = Rc::downgrade(&ui);
            move || {
                if let Some(ui) = ui.upgrade() {
                    ui.edit(control);
                }
            }
        };
        let edit = on_edit(Control::NoiseMode);
        ui.noise_mode.connect_selected_notify(move |_| edit());
        let edit = on_edit(Control::Strength);
        ui.strength.connect_selected_notify(move |_| edit());
        let edit = on_edit(Control::Anc);
        ui.anc.connect_active_notify(move |_| edit());
        let edit = on_edit(Control::Transparency);
        ui.transparency.connect_value_changed(move |_| edit());
        let edit = on_edit(Control::Adaptive);
        ui.adaptive.connect_active_notify(move |_| edit());
        let edit = on_edit(Control::Touch);
        ui.touch.connect_active_notify(move |_| edit());
        let edit = on_edit(Control::Wind);
        ui.wind.connect_selected_notify(move |_| edit());
        let weak = Rc::downgrade(&ui);
        reset.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.eq
                    .borrow()
                    .iter()
                    .for_each(|(_, scale)| scale.set_value(0.0));
            }
        });
        let on_event = |action: fn(&Rc<Self>)| {
            let ui = Rc::downgrade(&ui);
            move || {
                if let Some(ui) = ui.upgrade() {
                    action(&ui);
                }
            }
        };
        let pick = on_event(Self::pick_preset);
        ui.preset.connect_selected_notify(move |_| pick());
        let save = on_event(Self::ask_preset_name);
        save_preset.connect_clicked(move |_| save());
        let delete = on_event(Self::delete_preset);
        ui.delete_preset.connect_clicked(move |_| delete());
        (ui, window)
    }

    fn model(&self) -> Option<String> {
        let state = self.state.borrow();
        Some(state.as_ref().ok()?.first()?.model.clone())
    }

    /// Gains as the sliders show them.
    fn gains(&self) -> Vec<f32> {
        let gain = |(_, s): &(_, gtk::Scale)| (s.value() * 10.0).round() as f32 / 10.0;
        self.eq.borrow().iter().map(gain).collect()
    }

    fn selected_preset(&self) -> Option<String> {
        let i = (self.preset.selected() as usize).checked_sub(1)?;
        self.preset_names.borrow().get(i).cloned()
    }

    fn change_presets(self: &Rc<Self>, change: impl FnOnce(&mut Presets) -> anyhow::Result<()>) {
        if let Err(e) = Presets::load().and_then(|mut presets| change(&mut presets)) {
            eprintln!("presets not changed: {e:#}");
            self.toasts
                .add_toast(adw::Toast::new("Couldn't change the presets"));
        }
        self.show();
    }

    /// Moves the sliders, which sends the change.
    fn pick_preset(self: &Rc<Self>) {
        if self.showing.get() {
            return;
        }
        let gains = self
            .selected_preset()
            .zip(self.model())
            .and_then(|(name, model)| Presets::load().ok()?.get(&model, &name));
        match gains {
            Some(gains) if gains.len() == self.eq.borrow().len() => {
                for ((_, scale), gain) in self.eq.borrow().iter().zip(gains) {
                    scale.set_value(gain.into());
                }
            }
            Some(_) => {
                self.toasts.add_toast(adw::Toast::new(
                    "This preset has a different number of bands",
                ));
                self.show();
            }
            None => self.show(),
        }
    }

    fn ask_preset_name(self: &Rc<Self>) {
        let Some(model) = self.model() else { return };
        let gains = self.gains();
        let name = gtk::Entry::builder().activates_default(true).build();
        name.update_property(&[gtk::accessible::Property::Label("Preset name")]);
        name.set_text(&self.selected_preset().unwrap_or_default());
        let dialog = adw::AlertDialog::builder()
            .heading("Save preset")
            .body("A preset with the same name is replaced.")
            .extra_child(&name)
            .default_response("save")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("save", "Save")]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        let check = |name: &gtk::Entry, dialog: &adw::AlertDialog| {
            dialog.set_response_enabled("save", !name.text().trim().is_empty());
        };
        check(&name, &dialog);
        let weak = dialog.downgrade();
        name.connect_changed(move |name| {
            if let Some(dialog) = weak.upgrade() {
                check(name, &dialog);
            }
        });
        let ui = Rc::downgrade(self);
        let entry = name.clone();
        dialog.connect_response(Some("save"), move |_, _| {
            if let Some(ui) = ui.upgrade() {
                ui.change_presets(|presets| presets.save(&model, &entry.text(), &gains));
            }
        });
        dialog.present(Some(&self.toasts));
        name.grab_focus();
    }

    fn delete_preset(self: &Rc<Self>) {
        let Some((name, model)) = self.selected_preset().zip(self.model()) else {
            return;
        };
        let gains = Presets::load()
            .ok()
            .and_then(|presets| presets.get(&model, &name));
        self.change_presets(|presets| presets.delete(&model, &name));
        let Some(gains) = gains else { return };
        let toast = adw::Toast::builder()
            .title("Preset deleted")
            .button_label("Undo")
            .build();
        let ui = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.change_presets(|presets| presets.save(&model, &name, &gains));
            }
        });
        self.toasts.add_toast(toast);
    }

    fn show_presets(&self, s: &Status) {
        // Read each time: the command line may have changed them.
        let presets = Presets::load();
        self.preset.set_sensitive(presets.is_ok());
        let presets = match presets {
            Ok(presets) => {
                self.preset.set_subtitle("");
                presets
            }
            Err(e) => {
                eprintln!("{e:#}");
                self.preset.set_subtitle("Can't read the presets file");
                return;
            }
        };
        let before = self.selected_preset();
        let names = presets.names(&s.model);
        if self.preset.model().is_none() || *self.preset_names.borrow() != names {
            let items = gtk::StringList::new(&["Custom"]);
            names.iter().for_each(|name| items.append(name));
            self.preset.set_model(Some(&items));
        }
        // Two presets can be equal; keep the one the user picked.
        let matches = |name: &String| presets.matches(&s.model, name, &s.eq);
        let current = before
            .filter(matches)
            .or_else(|| names.iter().find(|n| matches(n)).cloned());
        let selected = names.iter().position(|name| Some(name) == current.as_ref());
        self.preset
            .set_selected(selected.map_or(0, |i| i as u32 + 1));
        self.delete_preset.set_sensitive(selected.is_some());
        *self.preset_names.borrow_mut() = names;
    }

    /// Sends the control's current value to the headphones.
    fn edit(self: &Rc<Self>, control: Control) {
        if self.showing.get() {
            return;
        }
        let ui = self.clone();
        let latest = &self.latest[control as usize];
        latest.set(latest.get().wrapping_add(1));
        let this = latest.get();
        self.edits.set(self.edits.get() + 1);
        glib::spawn_future_local(async move {
            if matches!(control, Control::Transparency | Control::Eq) {
                glib::timeout_future(DEBOUNCE).await;
            }
            if ui.latest[control as usize].get() == this {
                let result = match control {
                    Control::NoiseMode => {
                        let mode = NoiseMode::ALL[ui.noise_mode.selected() as usize];
                        ui.service.set_noise_mode(mode).await
                    }
                    Control::Strength => {
                        let (_, value) = STRENGTHS[ui.strength.selected() as usize];
                        ui.service.set_transparency_strength(value).await
                    }
                    Control::Anc => ui.service.set_anc(ui.anc.is_active()).await,
                    Control::Transparency => {
                        let level = ui.transparency.value().round() as u8;
                        ui.service.set_transparency(level).await
                    }
                    Control::Adaptive => ui.service.set_adaptive(ui.adaptive.is_active()).await,
                    Control::Wind => ui.service.set_wind(ui.wind.selected() as u8).await,
                    Control::Touch => ui.service.set_touch(ui.touch.is_active()).await,
                    Control::Eq => ui.service.set_eq(ui.gains()).await,
                };
                if let Err(e) = result {
                    eprintln!("change failed: {e}");
                    ui.toasts
                        .add_toast(adw::Toast::new("Couldn't change the setting"));
                }
            }
            ui.edits.set(ui.edits.get() - 1);
            // Also puts the control back if the change failed.
            ui.refresh().await;
        });
    }

    async fn refresh(self: &Rc<Self>) {
        let state = self.service.devices().await.map_err(|e| e.to_string());
        *self.state.borrow_mut() = state;
        self.show();
    }

    fn show(self: &Rc<Self>) {
        if self.edits.get() > 0 {
            return;
        }
        // ponytail: shows the first headphones; add a picker when the service reports several.
        let state = self.state.borrow();
        let status = match &*state {
            Ok(devices) => devices.first(),
            Err(e) => {
                eprintln!("cannot reach the service: {e}");
                self.empty.set_title("Can't reach the service");
                // After an update, a window left open can't talk to the new service.
                self.empty.set_description(Some(
                    "Close this window and open it again. If that doesn't help, run: budkeeper daemon",
                ));
                self.stack.set_visible_child_name("empty");
                return;
            }
        };
        let Some(s) = status else {
            self.empty.set_title("No headphones connected");
            self.empty
                .set_description(Some("Connect them in your Bluetooth settings."));
            self.stack.set_visible_child_name("empty");
            return;
        };
        self.showing.set(true);
        self.device.set_title(&glib::markup_escape_text(&s.model));
        self.device.set_description(Some(&format!(
            "Firmware {}",
            glib::markup_escape_text(&s.firmware)
        )));
        self.battery.set_label(&s.battery_text());
        self.touch.set_active(s.touch);
        self.touch.set_visible(s.has_touch);
        let mode = s.noise_mode();
        let index = NoiseMode::ALL.iter().position(|m| *m == mode);
        self.noise_mode
            .set_selected(index.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        self.noise_mode.set_visible(s.has_noise_modes());
        self.strength.set_selected(s.strength_index() as u32);
        self.strength.set_visible(s.has_transparency_strength);
        self.anc.set_active(s.anc);
        self.anc.set_visible(!s.has_noise_modes());
        self.transparency.set_value(s.transparency.into());
        self.transparency_row.set_visible(!s.has_noise_modes());
        self.adaptive.set_active(s.adaptive);
        self.adaptive.set_visible(s.has_adaptive);
        self.wind.set_selected(s.wind.into());
        self.wind.set_visible(!s.has_noise_modes());
        self.show_eq(s);
        self.show_presets(s);
        self.stack.set_visible_child_name("device");
        self.showing.set(false);
    }

    fn show_eq(self: &Rc<Self>, s: &Status) {
        let mut bands = self.eq.borrow_mut();
        if bands.len() != s.eq.len() || self.eq_range.get() != s.eq_range {
            for (row, _) in bands.drain(..) {
                self.eq_group.remove(&row);
            }
            let (min, max) = s.eq_range;
            for band in 1..=s.eq.len() {
                let (row, scale) = slider_row(&format!("Band {band}"), min.into(), max.into(), 0.1);
                scale.set_digits(1);
                scale.set_format_value_func(|_, value| format!("{value:+.1} dB"));
                scale.add_mark(0.0, gtk::PositionType::Bottom, None);
                let ui = Rc::downgrade(self);
                scale.connect_value_changed(move |_| {
                    if let Some(ui) = ui.upgrade() {
                        ui.edit(Control::Eq);
                    }
                });
                self.eq_group.add(&row);
                bands.push((row, scale));
            }
            self.eq_range.set(s.eq_range);
        }
        for ((_, scale), gain) in bands.iter().zip(&s.eq) {
            scale.set_value((*gain).into());
        }
        self.eq_group.set_visible(!bands.is_empty());
    }

    /// Follows the service: headphone changes, and the service itself starting or stopping.
    async fn follow(self: Rc<Self>) -> zbus::Result<()> {
        let changes = self.service.receive_changed().await?.map(|_| ());
        let restarts = self
            .service
            .inner()
            .receive_owner_changed()
            .await?
            .map(|_| ());
        let mut events = futures::stream::select(changes, restarts);
        self.refresh().await;
        while events.next().await.is_some() {
            self.refresh().await;
        }
        Ok(())
    }
}

fn main() -> glib::ExitCode {
    // zbus does its I/O on this runtime; GTK keeps the main thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("cannot start a worker thread");
    let _context = runtime.enter();

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        // A second launch only raises the window.
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        let app = app.clone();
        // Keeps the app alive until the window does.
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let result = async {
                let bus = zbus::Connection::session().await?;
                let (ui, window) = Ui::new(&app, ApiProxy::new(&bus).await?);
                window.present();
                drop(hold);
                ui.follow().await
            };
            if let Err(e) = result.await {
                eprintln!("cannot reach the desktop's message bus: {e}");
            }
        });
    });
    app.run()
}
