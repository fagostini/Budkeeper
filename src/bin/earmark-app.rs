//! Desktop window. A client of the background service: it draws whatever the
//! service reports and knows nothing about brands or Bluetooth.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use earmark::daemon::ApiProxy;
use earmark::gaia::Status;
use futures::StreamExt;
use gtk::glib;

const APP_ID: &str = "org.earmark.Earmark";
/// Dragging a slider sends one change once it rests this long.
const DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
enum Control {
    Anc,
    Transparency,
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
    latest: [Cell<u32>; 3],

    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    device: adw::PreferencesGroup,
    battery: gtk::Label,
    anc: adw::SwitchRow,
    transparency: gtk::Scale,
    eq_group: adw::PreferencesGroup,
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

        let anc = adw::SwitchRow::builder().title("Noise cancelling").build();
        let (transparency_row, transparency) = slider_row("Transparency", 0.0, 100.0, 1.0);
        transparency.set_digits(0);
        transparency.set_format_value_func(|_, value| format!("{value:.0}%"));
        let noise = adw::PreferencesGroup::builder()
            .title("Noise control")
            .build();
        noise.add(&anc);
        noise.add(&transparency_row);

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
            .title("Earmark")
            .default_width(460)
            .default_height(800)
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
            anc,
            transparency,
            eq_group,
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
        let edit = on_edit(Control::Anc);
        ui.anc.connect_active_notify(move |_| edit());
        let edit = on_edit(Control::Transparency);
        ui.transparency.connect_value_changed(move |_| edit());
        let weak = Rc::downgrade(&ui);
        reset.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.eq
                    .borrow()
                    .iter()
                    .for_each(|(_, scale)| scale.set_value(0.0));
            }
        });
        (ui, window)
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
            if !matches!(control, Control::Anc) {
                glib::timeout_future(DEBOUNCE).await;
            }
            if ui.latest[control as usize].get() == this {
                let result = match control {
                    Control::Anc => ui.service.set_anc(ui.anc.is_active()).await,
                    Control::Transparency => {
                        let level = ui.transparency.value().round() as u8;
                        ui.service.set_transparency(level).await
                    }
                    Control::Eq => {
                        let gain =
                            |(_, s): &(_, gtk::Scale)| (s.value() * 10.0).round() as f32 / 10.0;
                        let gains = ui.eq.borrow().iter().map(gain).collect();
                        ui.service.set_eq(gains).await
                    }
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
                self.empty.set_title("Service not running");
                self.empty
                    .set_description(Some("Start it with: earmark daemon"));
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
        self.anc.set_active(s.anc);
        self.transparency.set_value(s.transparency.into());
        self.show_eq(s);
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
