use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    env, fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use genoa_package_manager::{
    OptionalPackage, PackageSearch, PackageSearchResult, PackageSource, optional_packages,
    package_is_installed, search_packages,
};
use genoa_settings::config_adoption::{
    AdoptionPreview, apply_preview, preview_adoption, preview_manual_takeover,
};
use genoa_settings::drawer::{
    AUTOMATIC_WIDGET_ID, DesktopApplication, DrawerItem, DrawerSettings,
    automatic_drawer_application_id, drawer_applications, drawer_icon, max_drawer_entries,
    selectable_icons,
};
use genoa_settings::drawer_icons::import_icon;
use genoa_settings::idle::{IdleProfile, IdleSettings};
use genoa_settings::managed_config::render_managed_compositor_config;
use genoa_settings::startup::StartupApps;
use genoa_settings::wallpaper::{
    DecodedThumbnail, Wallpaper, configured_lock_wallpaper, decode_thumbnail, load_wallpapers,
    save_lock_wallpaper, validate_wallpaper,
};
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, DropDown, FlowBox, Grid, Image,
    Label, MenuButton, Orientation, Picture, Popover, ScrolledWindow, SearchEntry, Stack,
    StackSidebar, StringList, StringObject, Switch, gdk, gio, glib,
};

const MAX_VISIBLE_WALLPAPERS: usize = 72;
const NIRI_IDLE_UNIT: &str = include_str!("../../idle-manager/genoa-niri-idle.service");
const SWAY_IDLE_UNIT: &str = include_str!("../../idle-manager/genoa-sway-idle.service");
const MANAGED_IDLE_UNIT_MARKER: &str = "# Managed by Genoa Settings.";
const TIMEOUT_MINUTES: &[u32] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 20, 25, 30, 45, 60, 90, 120, 180, 240,
];

struct ThumbnailTask {
    generation: u64,
    id: u64,
    wallpaper: Wallpaper,
}

struct ThumbnailResult {
    generation: u64,
    id: u64,
    thumbnail: Option<DecodedThumbnail>,
}

#[derive(Clone)]
struct WallpaperGallery {
    gallery: FlowBox,
    selected: Rc<RefCell<Option<Wallpaper>>>,
    selected_label: Label,
    thumbnail_tasks: mpsc::Sender<ThumbnailTask>,
    generation: Arc<AtomicU64>,
    thumbnail_views: Rc<RefCell<HashMap<u64, Picture>>>,
    next_thumbnail_id: Rc<Cell<u64>>,
}

pub fn build(application: &Application) {
    if let Err(error) = render_managed_compositor_config() {
        eprintln!("genoa-settings: could not refresh managed compositor config: {error}");
    }
    if let Err(error) = genoa_settings::drawer::ensure_waybar_fragment() {
        eprintln!("genoa-settings: could not refresh the app drawer: {error}");
    }

    if let Some(settings) = gtk4::Settings::default() {
        settings.set_gtk_icon_theme_name(Some("Adwaita"));
        settings.set_gtk_application_prefer_dark_theme(true);
    }

    let pages = Stack::builder()
        .hexpand(true)
        .vexpand(true)
        .transition_type(gtk4::StackTransitionType::SlideLeftRight)
        .build();
    pages.add_titled(&overview_page(), Some("overview"), "Overview");
    pages.add_titled(&wallpaper_page(), Some("wallpaper"), "Wallpaper");
    let active_idle_profile = active_idle_profile();
    let (idle_settings, load_warning) = IdleSettings::load_for(active_idle_profile);
    pages.add_titled(
        &lock_and_sleep_page(active_idle_profile, &idle_settings, load_warning.as_deref()),
        Some("lock-and-sleep"),
        "Lock and sleep",
    );
    pages.add_titled(
        &startup_apps_page(active_idle_profile),
        Some("startup-apps"),
        "Startup apps",
    );
    pages.add_titled(
        &compositor_integration_page(active_idle_profile),
        Some("compositor-integration"),
        "Compositor integration",
    );
    pages.add_titled(
        &optional_packages_page(),
        Some("packages"),
        "Optional packages",
    );
    pages.add_titled(&app_drawer_page(), Some("app-drawer"), "App drawer");

    let navigation = StackSidebar::builder().stack(&pages).build();
    navigation.set_width_request(190);

    let root = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    root.append(&navigation);
    root.append(&pages);

    let window = ApplicationWindow::builder()
        .application(application)
        .title("Genoa Settings")
        .default_width(960)
        .default_height(640)
        .child(&root)
        .build();
    window.present();
}

fn overview_page() -> GtkBox {
    let page = page_container();
    page.append(&heading(
        "Genoa Settings",
        "A home for Genoa's user-facing controls.",
    ));
    page.append(&section(
        "Foundation ready",
        "This standalone GTK4 application manages the lock and sleep policy used by Genoa's Niri and Sway sessions.",
    ));
    page.append(&section(
        "Optional apps",
        "Personal applications are opt-in. Genoa keeps the base system lean and updates its Arch repository packages separately.",
    ));
    page
}

fn active_idle_profile() -> IdleProfile {
    if env::var_os("SWAYSOCK").is_some() {
        IdleProfile::Sway
    } else {
        IdleProfile::Niri
    }
}

fn startup_apps_page(active_profile: IdleProfile) -> GtkBox {
    let page = page_container();
    page.append(&heading(
        "Startup apps",
        "Choose the small session helpers Genoa starts for each compositor. Changes take effect the next time that compositor session starts.",
    ));

    let profile = profile_control("Edit startup apps for", active_profile);
    page.append(&profile.row);

    let blueman = Switch::builder().valign(Align::Center).build();
    let (startup, load_warning) = load_startup_apps(active_profile);
    blueman.set_active(startup.blueman_applet);
    let blueman_row = preference_row(
        "Bluetooth tray applet",
        "Start Blueman when this session begins. It appears only after a compatible tray host is running.",
        &blueman,
    );
    page.append(&blueman_row);

    let save = Button::with_label("Save startup apps");
    save.add_css_class("suggested-action");
    save.set_halign(Align::Start);
    let status = Label::builder().xalign(0.0).wrap(true).build();
    if let Some(warning) = load_warning {
        status.set_label(&format!(
            "The saved startup apps could not be used: {warning}. Showing defaults."
        ));
    }
    page.append(&save);
    page.append(&status);

    configure_startup_profile_selection(&profile.selector, &blueman, &status, active_profile);
    configure_startup_save(&save, &status, &profile.selector, &blueman, active_profile);

    page
}

fn load_startup_apps(profile: IdleProfile) -> (StartupApps, Option<String>) {
    match StartupApps::load_for(profile) {
        Ok(settings) => (settings, None),
        Err(error) => (StartupApps::defaults(profile), Some(error)),
    }
}

fn compositor_integration_page(active_profile: IdleProfile) -> GtkBox {
    let page = page_container();
    page.append(&heading(
        "Compositor integration",
        "Genoa can manage only its small startup, lock, and idle integration. Your layout, inputs, outputs, window rules, and personal keybindings stay yours.",
    ));

    let profile = profile_control("Edit integration for", active_profile);
    page.append(&profile.row);
    page.append(&section(
        "Adopt managed integration",
        "Preview adds one final Genoa include to the selected compositor configuration. It never removes personal commands. Applying creates a private timestamped backup first.",
    ));

    let controls = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(10)
        .build();
    let preview_adoption = Button::with_label("Preview adoption");
    let preview_manual = Button::with_label("Preview manual takeover");
    let apply = Button::with_label("Apply preview");
    apply.add_css_class("suggested-action");
    apply.set_sensitive(false);
    controls.append(&preview_adoption);
    controls.append(&preview_manual);
    controls.append(&apply);
    page.append(&controls);

    let preview_text = Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .css_classes(["monospace"])
        .build();
    preview_text.set_label("Choose a preview before applying a configuration change.");
    let status = Label::builder().xalign(0.0).wrap(true).build();
    page.append(&preview_text);
    page.append(&status);

    let preview = Rc::new(RefCell::new(None::<AdoptionPreview>));
    configure_integration_profile_selection(
        &profile.selector,
        &preview,
        &preview_text,
        &apply,
        &status,
        active_profile,
    );
    configure_adoption_preview(
        &preview_adoption,
        &profile.selector,
        &preview,
        &preview_text,
        &apply,
        &status,
        active_profile,
    );
    configure_manual_takeover_preview(
        &preview_manual,
        &profile.selector,
        &preview,
        &preview_text,
        &apply,
        &status,
        active_profile,
    );
    configure_integration_apply(&apply, &preview, &preview_text, &status);

    page
}

fn configure_integration_profile_selection(
    selector: &DropDown,
    preview: &Rc<RefCell<Option<AdoptionPreview>>>,
    preview_text: &Label,
    apply: &Button,
    status: &Label,
    active_profile: IdleProfile,
) {
    let preview = Rc::clone(preview);
    let preview_text = preview_text.clone();
    let apply = apply.clone();
    let status = status.clone();
    selector.connect_selected_notify(move |selector| {
        *preview.borrow_mut() = None;
        apply.set_label("Apply preview");
        apply.set_sensitive(false);
        preview_text.set_label("Choose a preview before applying a configuration change.");
        status.set_label(&format!(
            "Showing {} compositor integration.",
            profile_name(profile_from_selector(selector, active_profile))
        ));
    });
}

fn configure_adoption_preview(
    button: &Button,
    selector: &DropDown,
    preview: &Rc<RefCell<Option<AdoptionPreview>>>,
    preview_text: &Label,
    apply: &Button,
    status: &Label,
    active_profile: IdleProfile,
) {
    let selector = selector.clone();
    let preview = Rc::clone(preview);
    let preview_text = preview_text.clone();
    let apply = apply.clone();
    let status = status.clone();
    button.connect_clicked(move |_| {
        let profile = profile_from_selector(&selector, active_profile);
        set_integration_preview(
            preview_adoption(profile),
            &preview,
            &preview_text,
            &apply,
            &status,
        );
    });
}

fn configure_manual_takeover_preview(
    button: &Button,
    selector: &DropDown,
    preview: &Rc<RefCell<Option<AdoptionPreview>>>,
    preview_text: &Label,
    apply: &Button,
    status: &Label,
    active_profile: IdleProfile,
) {
    let selector = selector.clone();
    let preview = Rc::clone(preview);
    let preview_text = preview_text.clone();
    let apply = apply.clone();
    let status = status.clone();
    button.connect_clicked(move |_| {
        let profile = profile_from_selector(&selector, active_profile);
        set_integration_preview(
            preview_manual_takeover(profile),
            &preview,
            &preview_text,
            &apply,
            &status,
        );
    });
}

fn set_integration_preview(
    result: Result<AdoptionPreview, String>,
    preview: &Rc<RefCell<Option<AdoptionPreview>>>,
    preview_text: &Label,
    apply: &Button,
    status: &Label,
) {
    match result {
        Ok(next_preview) => {
            preview_text.set_label(&next_preview.description());
            apply.set_label(next_preview.apply_label());
            apply.set_sensitive(next_preview.has_change());
            *preview.borrow_mut() = Some(next_preview);
            status.set_label("Preview ready. Review it, then apply the exact displayed change.");
        }
        Err(error) => {
            *preview.borrow_mut() = None;
            apply.set_label("Apply preview");
            apply.set_sensitive(false);
            preview_text.set_label("No preview is available.");
            status.set_label(&error);
        }
    }
}

fn configure_integration_apply(
    apply: &Button,
    preview: &Rc<RefCell<Option<AdoptionPreview>>>,
    preview_text: &Label,
    status: &Label,
) {
    let preview_state = Rc::clone(preview);
    let preview_text = preview_text.clone();
    let apply_for_handler = apply.clone();
    let status = status.clone();
    apply.connect_clicked(move |_| {
        let borrowed = preview_state.borrow();
        let Some(preview) = borrowed.as_ref() else {
            status.set_label("Create a fresh preview before applying a change.");
            return;
        };
        if preview.needs_managed_fragment()
            && let Err(error) = render_managed_compositor_config()
        {
            status.set_label(&format!(
                "Could not prepare Genoa's managed integration: {error}"
            ));
            return;
        }
        match apply_preview(preview) {
            Ok(backup) => {
                status.set_label(&format!(
                    "Applied. The original configuration is backed up privately in {}.",
                    backup.display()
                ));
                preview_text.set_label(
                    "Change applied. Create a new preview before making another change.",
                );
                apply_for_handler.set_label("Apply preview");
                apply_for_handler.set_sensitive(false);
                drop(borrowed);
                *preview_state.borrow_mut() = None;
            }
            Err(error) => status.set_label(&error),
        }
    });
}

fn configure_startup_profile_selection(
    selector: &DropDown,
    blueman: &Switch,
    status: &Label,
    active_profile: IdleProfile,
) {
    let blueman = blueman.clone();
    let status = status.clone();
    selector.connect_selected_notify(move |selector| {
        let profile = profile_from_selector(selector, active_profile);
        let (settings, warning) = load_startup_apps(profile);
        blueman.set_active(settings.blueman_applet);
        match warning {
            Some(warning) => status.set_label(&format!(
                "The saved {} startup apps could not be used: {warning}. Showing defaults.",
                profile_name(profile)
            )),
            None => status.set_label(&format!("Showing {} startup apps.", profile_name(profile))),
        }
    });
}

fn configure_startup_save(
    save: &Button,
    status: &Label,
    profile_selector: &DropDown,
    blueman: &Switch,
    active_profile: IdleProfile,
) {
    let status = status.clone();
    let profile_selector = profile_selector.clone();
    let blueman = blueman.clone();
    save.connect_clicked(move |_| {
        let profile = profile_from_selector(&profile_selector, active_profile);
        let settings = StartupApps {
            blueman_applet: blueman.is_active(),
        };
        if let Err(error) = settings.save_for(profile) {
            status.set_label(&error);
            return;
        }
        if let Err(error) = render_managed_compositor_config() {
            status.set_label(&format!(
                "Saved, but could not update the compositor startup configuration: {error}"
            ));
            return;
        }
        status.set_label(&format!(
            "Saved. Blueman will follow this setting next time you start a {} session.",
            profile_name(profile)
        ));
    });
}

fn optional_packages_page() -> GtkBox {
    let page = page_container();
    page.append(&heading(
        "Optional packages",
        "Install personal applications without adding them to every Genoa system.",
    ));
    page.append(&section(
        "How this works",
        "Arch repository packages install with Pacman. AUR packages open a terminal that shows the package, the reviewed Yay source and revision when needed, and asks before any build or sudo action.",
    ));

    let status = Label::builder().xalign(0.0).wrap(true).build();
    let list = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(10)
        .build();
    let (search_controls, search_results) = package_search_controls(&status);
    list.append(
        &Label::builder()
            .label("Find a package")
            .xalign(0.0)
            .css_classes(["heading"])
            .margin_top(4)
            .build(),
    );
    list.append(
        &Label::builder()
            .label(
                "Search Arch repositories and, when Yay is installed, the AUR. Package names only.",
            )
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build(),
    );
    list.append(&search_controls);
    list.append(&search_results);
    list.append(
        &Label::builder()
            .label("Suggested applications")
            .xalign(0.0)
            .css_classes(["heading"])
            .margin_top(10)
            .build(),
    );
    for package in optional_packages() {
        list.append(&optional_package_row(*package, &status));
    }
    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .min_content_height(340)
        .child(&list)
        .build();
    page.append(&scroll);
    page.append(&status);
    page
}

fn app_drawer_page() -> GtkBox {
    let page = page_container();
    page.append(
        &Label::builder()
            .label("App drawer")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );

    let status = Label::builder().xalign(0.0).wrap(true).build();
    let settings = match DrawerSettings::load() {
        Ok(settings) => settings,
        Err(error) => {
            status.set_label(&format!(
                "Could not load saved app drawer choices: {error}. No changes have been made."
            ));
            DrawerSettings::default()
        }
    };
    let applications = Rc::new(drawer_applications());
    let selected = Rc::new(RefCell::new(settings.items().to_vec()));
    let rows = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(8)
        .build();
    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .min_content_height(280)
        .child(&rows)
        .build();
    refresh_app_drawer_rows(&rows, &selected, &applications, &status);
    if applications.is_empty() {
        status.set_label("No personal applications were found.");
    }
    page.append(&app_drawer_picker_controls(
        &rows,
        &selected,
        &applications,
        &status,
    ));
    page.append(&scroll);
    page.append(&save_app_drawer_button(selected, &status));
    page.append(&status);
    page
}

fn app_drawer_picker_controls(
    rows: &GtkBox,
    selected: &Rc<RefCell<Vec<DrawerItem>>>,
    applications: &Rc<Vec<DesktopApplication>>,
    status: &Label,
) -> GtkBox {
    let choices = StringList::new(&["Choose an app"]);
    for app in applications.iter() {
        choices.append(&app.name);
    }
    let chooser = DropDown::builder()
        .model(&choices)
        .expression(StringObject::this_expression("string"))
        .enable_search(true)
        .hexpand(true)
        .selected(0)
        .sensitive(!applications.is_empty())
        .build();
    if chooser.has_property("search-match-mode") {
        chooser.set_property("search-match-mode", gtk4::StringFilterMatchMode::Substring);
    }
    let rows = rows.downgrade();
    let selected = selected.clone();
    let apps = applications.clone();
    let message = status.clone();
    let weak_chooser = chooser.downgrade();
    let choose: Rc<dyn Fn(&str)> = Rc::new(move |icon| {
        let Some(chooser) = weak_chooser.upgrade() else {
            return;
        };
        let Some(app) = chooser
            .selected()
            .checked_sub(1)
            .and_then(|i| apps.get(i as usize))
        else {
            return;
        };
        let result = assign_drawer_icon(&mut selected.borrow_mut(), &app.desktop_id, icon);
        match result {
            Ok(()) => {
                if let Some(rows) = rows.upgrade() {
                    refresh_app_drawer_rows(&rows, &selected, &apps, &message);
                }
                message.set_label("");
            }
            Err(error) => message.set_label(&error),
        }
        chooser.set_selected(0);
    });
    let picker = icon_picker(choose.clone(), status);
    let controls = GtkBox::new(Orientation::Horizontal, 10);
    controls.append(&chooser);
    controls.append(&picker);
    let applications = applications.clone();
    chooser.connect_selected_notify(move |chooser| {
        let app = chooser
            .selected()
            .checked_sub(1)
            .and_then(|i| applications.get(i as usize));
        let automatic =
            app.is_some_and(|app| automatic_drawer_application_id(&app.desktop_id).is_some());
        picker.set_sensitive(app.is_some() && !automatic);
        if automatic {
            choose(AUTOMATIC_WIDGET_ID);
        }
    });
    controls
}

fn assign_drawer_icon(
    drawer: &mut Vec<DrawerItem>,
    desktop_id: &str,
    icon: &str,
) -> Result<(), String> {
    let automatic = automatic_drawer_application_id(desktop_id);
    let widget_id = if automatic.is_some() {
        AUTOMATIC_WIDGET_ID
    } else {
        icon
    };
    let item = DrawerItem {
        desktop_id: desktop_id.to_string(),
        widget_id: widget_id.to_string(),
    };
    if drawer.contains(&item)
        || automatic.is_some_and(|id| {
            drawer
                .iter()
                .any(|other| automatic_drawer_application_id(&other.desktop_id) == Some(id))
        })
    {
        return Err("That shortcut is already in the drawer.".to_string());
    }
    if let Some(existing) = drawer
        .iter_mut()
        .find(|other| other.desktop_id == desktop_id)
    {
        *existing = item;
    } else if drawer.len() >= max_drawer_entries() {
        return Err(format!(
            "A drawer can have at most {} shortcuts.",
            max_drawer_entries()
        ));
    } else {
        drawer.push(item);
    }
    Ok(())
}

fn icon_picker(choose: Rc<dyn Fn(&str)>, status: &Label) -> MenuButton {
    let popup = Popover::new();
    let content = GtkBox::new(Orientation::Vertical, 6);
    let scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(280)
        .build();
    let import = Button::with_label("Import icon…");
    content.append(&scroll);
    content.append(&import);
    popup.set_child(Some(&content));
    let on_import = choose.clone();
    let status = status.clone();
    let weak_popup = popup.downgrade();
    import.connect_clicked(move |button| {
        let parent = button.root().and_downcast::<gtk4::Window>();
        if let Some(popup) = weak_popup.upgrade() {
            popup.popdown();
        }
        let on_import = on_import.clone();
        let status = status.clone();
        choose_personal_icon(parent.as_ref(), on_import, status);
    });
    popup.connect_show(move |popup| {
        let grid = Grid::builder().column_spacing(4).row_spacing(4).build();
        for (index, id) in (0_i32..).zip(selectable_icons()) {
            let button = Button::builder()
                .child(&drawer_image(&id, None))
                .css_classes(["flat"])
                .width_request(46)
                .height_request(46)
                .build();
            let label = icon_accessible_label(&id, index);
            button.update_property(&[gtk4::accessible::Property::Label(&label)]);
            let choose = choose.clone();
            let popup = popup.downgrade();
            button.connect_clicked(move |_| {
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
                choose(&id);
            });
            grid.attach(&button, index % 6, index / 6, 1, 1);
        }
        scroll.set_child(Some(&grid));
    });
    MenuButton::builder()
        .label("Choose an icon")
        .always_show_arrow(true)
        .sensitive(false)
        .popover(&popup)
        .build()
}

fn icon_accessible_label(id: &str, index: i32) -> String {
    if id.starts_with("personal:") {
        format!("Personal icon {}", index + 1)
    } else {
        id.trim_start_matches("bundled:").replace(['_', '-'], " ")
    }
}

fn choose_personal_icon(parent: Option<&gtk4::Window>, choose: Rc<dyn Fn(&str)>, status: Label) {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("SVG and PNG icons"));
    filter.add_mime_type("image/svg+xml");
    filter.add_mime_type("image/png");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    let dialog = gtk4::FileDialog::builder()
        .title("Import icon")
        .filters(&filters)
        .build();
    let selection = dialog.open_future(parent);
    glib::spawn_future_local(async move {
        let file = match selection.await {
            Ok(file) => file,
            Err(error) if error.matches(gtk4::DialogError::Dismissed) => return,
            Err(error) => {
                status.set_label(&error.to_string());
                return;
            }
        };
        let Some(path) = file.path() else {
            status.set_label("Choose a local file.");
            return;
        };
        match gio::spawn_blocking(move || import_icon(&path)).await {
            Ok(Ok(id)) => choose(&id),
            Ok(Err(error)) => status.set_label(&format!("Could not import icon. {error}")),
            Err(_) => status.set_label("Icon import stopped unexpectedly."),
        }
    });
}

fn drawer_image(id: &str, application: Option<&DesktopApplication>) -> Image {
    let icon = drawer_icon(id, application);
    let image = if Path::new(&icon).is_absolute() {
        Image::from_file(icon)
    } else {
        Image::from_icon_name(&icon)
    };
    image.set_pixel_size(26);
    image
}

fn refresh_app_drawer_rows(
    rows: &GtkBox,
    selected: &Rc<RefCell<Vec<DrawerItem>>>,
    applications: &Rc<Vec<DesktopApplication>>,
    status: &Label,
) {
    clear_children(rows);
    let drawer = selected.borrow().clone();
    if drawer.is_empty() {
        rows.append(
            &Label::builder()
                .label("No personal application shortcuts yet.")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
        return;
    }
    for item in drawer {
        rows.append(&app_drawer_row(&item, rows, selected, applications, status));
    }
}

fn app_drawer_row(
    item: &DrawerItem,
    rows: &GtkBox,
    selected: &Rc<RefCell<Vec<DrawerItem>>>,
    applications: &Rc<Vec<DesktopApplication>>,
    status: &Label,
) -> GtkBox {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(16)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    let details = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .build();
    let automatic = automatic_drawer_application_id(&item.desktop_id);
    let application = applications.iter().find(|app| {
        app.desktop_id == item.desktop_id
            || automatic
                .is_some_and(|id| automatic_drawer_application_id(&app.desktop_id) == Some(id))
    });
    let name = application.map_or(item.desktop_id.as_str(), |application| {
        application.name.as_str()
    });
    row.append(&drawer_image(&item.widget_id, application));
    details.append(
        &Label::builder()
            .label(name)
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    if application.is_none() {
        details.append(&drawer_status_label("Application is no longer installed"));
    }
    row.append(&details);
    let remove = Button::with_label("Remove");
    remove.set_valign(Align::Center);
    let item = item.clone();
    let rows = rows.downgrade();
    let selected = selected.clone();
    let applications = applications.clone();
    let status = status.clone();
    remove.connect_clicked(move |_| {
        selected.borrow_mut().retain(|current| current != &item);
        if let Some(rows) = rows.upgrade() {
            refresh_app_drawer_rows(&rows, &selected, &applications, &status);
        }
        status.set_label("Shortcut removed. Save to apply it to Waybar.");
    });
    row.append(&remove);
    row
}

fn drawer_status_label(label: &str) -> Label {
    Label::builder()
        .label(label)
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build()
}

fn save_app_drawer_button(selected: Rc<RefCell<Vec<DrawerItem>>>, status: &Label) -> Button {
    let save = Button::with_label("Save app drawer");
    save.add_css_class("suggested-action");
    save.set_halign(Align::Start);
    let status = status.clone();
    save.connect_clicked(move |_| {
        let result = DrawerSettings::from_items(selected.borrow().clone())
            .and_then(|settings| settings.save());
        match result {
            Ok(()) => match restart_waybar() {
                Ok(()) => status.set_label("Saved. Waybar is restarting."),
                Err(error) => {
                    status.set_label(&format!("Saved, but could not restart Waybar: {error}"));
                }
            },
            Err(error) => status.set_label(&error),
        }
    });
    save
}

fn package_search_controls(status: &Label) -> (GtkBox, GtkBox) {
    let controls = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(10)
        .build();
    let query = SearchEntry::builder()
        .hexpand(true)
        .placeholder_text("Search package names, e.g. obs-studio")
        .tooltip_text("Use up to three words made of letters, numbers, hyphens, or underscores.")
        .build();
    let search = Button::with_label("Search packages");
    search.add_css_class("suggested-action");
    let results = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(8)
        .build();
    controls.append(&query);
    controls.append(&search);

    let search_on_enter = search.clone();
    query.connect_activate(move |_| search_on_enter.emit_clicked());

    let query_for_search = query;
    let results_for_search = results.clone();
    let status_for_search = status.clone();
    search.connect_clicked(move |button| {
        let query = query_for_search.text().to_string();
        clear_children(&results_for_search);
        results_for_search.append(&Label::new(Some("Searching packages…")));
        button.set_sensitive(false);

        let (sender, receiver) = mpsc::channel::<Result<PackageSearch, String>>();
        if let Err(error) = thread::Builder::new()
            .name("genoa-package-search".to_string())
            .spawn(move || {
                let result = search_packages(&query).map_err(|error| error.to_string());
                let _ = sender.send(result);
            })
        {
            clear_children(&results_for_search);
            status_for_search.set_label(&format!("Could not start package search: {error}"));
            button.set_sensitive(true);
            return;
        }

        let results_for_response = results_for_search.clone();
        let status_for_response = status_for_search.clone();
        let search_button = button.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            match receiver.try_recv() {
                Ok(Ok(search_results)) => {
                    render_package_search_results(
                        &results_for_response,
                        &status_for_response,
                        &search_results,
                    );
                    search_button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    clear_children(&results_for_response);
                    status_for_response.set_label(&format!("Package search failed: {error}"));
                    search_button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    clear_children(&results_for_response);
                    status_for_response.set_label("Package search stopped unexpectedly.");
                    search_button.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            }
        });
    });
    (controls, results)
}

fn render_package_search_results(
    results_container: &GtkBox,
    status: &Label,
    search: &PackageSearch,
) {
    clear_children(results_container);
    if search.results.is_empty() {
        results_container.append(
            &Label::builder()
                .label("No matching packages found.")
                .xalign(0.0)
                .css_classes(["dim-label"])
                .build(),
        );
    } else {
        for result in &search.results {
            results_container.append(&package_search_result_row(result, status));
        }
    }
    if !search.aur_searched {
        results_container.append(&enable_aur_search_button(status));
    }

    let mut summary = format!("Found {} package result(s).", search.results.len());
    if let Some(error) = &search.aur_error {
        summary.push_str(" AUR search is unavailable: ");
        summary.push_str(error);
        summary.push('.');
    } else if !search.aur_searched {
        summary.push_str(" Yay is not installed, so AUR search is unavailable.");
    }
    if search.truncated {
        summary.push_str(" Results were capped for responsiveness; use more specific terms.");
    }
    status.set_label(&summary);
}

fn package_search_result_row(result: &PackageSearchResult, status: &Label) -> GtkBox {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(12)
        .margin_top(4)
        .margin_bottom(4)
        .margin_start(12)
        .margin_end(12)
        .build();
    let details = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    details.append(
        &Label::builder()
            .label(&result.package_name)
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    details.append(
        &Label::builder()
            .label(result.source.label())
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build(),
    );
    row.append(&details);
    let button = Button::with_label("Install");
    button.set_valign(Align::Center);
    let source = result.source;
    let package_name = result.package_name.clone();
    let status = status.clone();
    button.connect_clicked(move |_| match launch_discovered_package_installer(source, &package_name)
    {
        Ok(()) => status.set_label(&format!(
            "Opened the installer for {package_name}. Reopen this page afterward to refresh its status."
        )),
        Err(error) => status.set_label(&error),
    });
    row.append(&button);
    row
}

fn enable_aur_search_button(status: &Label) -> Button {
    let button = Button::with_label("Enable AUR search");
    button.set_halign(Align::Start);
    let status = status.clone();
    button.connect_clicked(move |_| match launch_package_terminal(["setup-yay"]) {
        Ok(()) => status.set_label(
            "Opened the Yay setup. Run this search again after the terminal reports that Yay is ready.",
        ),
        Err(error) => status.set_label(&error),
    });
    button
}

fn clear_children(container: &GtkBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn optional_package_row(package: OptionalPackage, status: &Label) -> GtkBox {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(16)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build();
    let details = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .build();
    details.append(
        &Label::builder()
            .label(format!("{} · {}", package.name, package.source.label()))
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    details.append(
        &Label::builder()
            .label(format!(
                "{}\nPackage: {}",
                package.description, package.package_name
            ))
            .xalign(0.0)
            .wrap(true)
            .build(),
    );

    let installed = package_is_installed(&package);
    let button = match installed {
        Ok(true) => {
            let button = Button::with_label("Installed");
            button.set_sensitive(false);
            button
        }
        Ok(false) => install_optional_package_button(package, status),
        Err(error) => {
            let button = Button::with_label("Unavailable");
            button.set_sensitive(false);
            status.set_label(&format!(
                "Could not query installed packages: {error}. Open Settings after Pacman is available."
            ));
            button
        }
    };
    button.set_valign(Align::Center);
    row.append(&details);
    row.append(&button);
    row
}

fn install_optional_package_button(package: OptionalPackage, status: &Label) -> Button {
    let button = Button::with_label("Install");
    button.add_css_class("suggested-action");
    let status = status.clone();
    button.connect_clicked(move |_| match launch_package_installer(package.id) {
        Ok(()) => status.set_label(&format!(
            "Opened the installer for {}. Reopen this page afterward to refresh its status.",
            package.name
        )),
        Err(error) => status.set_label(&error),
    });
    button
}

fn launch_package_installer(package_id: &str) -> Result<(), String> {
    launch_package_terminal(["install", package_id])
}

fn launch_discovered_package_installer(
    source: PackageSource,
    package_name: &str,
) -> Result<(), String> {
    let source = match source {
        PackageSource::Official => "official",
        PackageSource::Aur => "aur",
    };
    launch_package_terminal(["install-package", source, package_name])
}

fn launch_package_terminal<const N: usize>(arguments: [&str; N]) -> Result<(), String> {
    let terminal = configured_terminal()?;
    let package_helper = current_user_binary("genoa-packages")?;
    Command::new(terminal)
        .arg("--title=Genoa Optional Packages")
        .arg("-e")
        .arg(package_helper)
        .args(arguments)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("could not open the package installer: {error}"))
}

fn restart_waybar() -> Result<(), String> {
    let switcher = current_user_binary("waybar-switcher")?;
    Command::new(switcher)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("could not restart Waybar: {error}"))
}

fn configured_terminal() -> Result<PathBuf, String> {
    #[derive(serde::Deserialize)]
    struct GlobalConfig {
        terminal: String,
    }
    #[derive(serde::Deserialize)]
    struct Config {
        global: GlobalConfig,
    }

    let config_path = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is unavailable".to_string())?
        .join(".config/rust-dotfiles/config.toml");
    let config = fs::read_to_string(&config_path)
        .map_err(|error| format!("could not read {}: {error}", config_path.display()))?;
    let config = toml::from_str::<Config>(&config)
        .map_err(|error| format!("could not parse {}: {error}", config_path.display()))?;
    let terminal = PathBuf::from(config.global.terminal);
    if !terminal.is_absolute() || !terminal.is_file() {
        return Err(format!(
            "Configure global.terminal as an absolute executable path in {}",
            config_path.display()
        ));
    }
    Ok(terminal)
}

fn wallpaper_page() -> GtkBox {
    let page = page_container();
    page.append(&heading(
        "Wallpaper",
        "Choose an indexed image for the active desktop session or Genoa Lock.",
    ));

    let status = Label::builder().xalign(0.0).wrap(true).build();
    let selected_label = Label::builder()
        .xalign(0.0)
        .wrap(true)
        .label("Select an image below.")
        .build();
    let selected = Rc::new(RefCell::new(None::<Wallpaper>));
    let gallery = FlowBox::builder()
        .max_children_per_line(4)
        .homogeneous(true)
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(10)
        .column_spacing(10)
        .build();
    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .min_content_height(340)
        .child(&gallery)
        .build();
    let search = SearchEntry::builder()
        .placeholder_text("Search indexed wallpapers")
        .build();
    let gallery_generation = Arc::new(AtomicU64::new(0));
    let thumbnail_views = Rc::new(RefCell::new(HashMap::<u64, Picture>::new()));
    let next_thumbnail_id = Rc::new(Cell::new(0_u64));
    let (thumbnail_tasks, thumbnail_results) =
        start_thumbnail_loader(Arc::clone(&gallery_generation));
    receive_thumbnail_results(
        thumbnail_results,
        Arc::clone(&gallery_generation),
        Rc::clone(&thumbnail_views),
    );
    let gallery_state = WallpaperGallery {
        gallery,
        selected: Rc::clone(&selected),
        selected_label: selected_label.clone(),
        thumbnail_tasks,
        generation: gallery_generation,
        thumbnail_views,
        next_thumbnail_id,
    };

    match load_wallpapers() {
        Ok(wallpapers) if wallpapers.is_empty() => {
            status.set_label("No usable wallpapers were found in the index.");
        }
        Ok(wallpapers) => {
            gallery_state.populate(&wallpapers, "");
            search.connect_search_changed(move |entry| {
                gallery_state.populate(&wallpapers, entry.text().as_str());
            });
        }
        Err(error) => status.set_label(&format!(
            "Wallpaper thumbnails are unavailable: {error}. The wallpaper indexer will create them after it starts."
        )),
    }

    let (display_row, button_row) = wallpaper_actions(&selected, &status);
    page.append(&section(
        "Current lock background",
        &configured_lock_wallpaper().map_or_else(
            || "Genoa Lock is using its built-in background.".to_string(),
            |path| format!("{}", path.display()),
        ),
    ));
    page.append(&search);
    page.append(&scroll);
    page.append(&selected_label);
    page.append(&display_row);
    page.append(&button_row);
    page.append(&status);
    page
}

fn wallpaper_actions(
    selected: &Rc<RefCell<Option<Wallpaper>>>,
    status: &Label,
) -> (GtkBox, GtkBox) {
    let output_selector = active_output_selector(status);
    let apply_session = Button::with_label("Apply to selected display");
    apply_session.set_halign(Align::Start);
    let selected_for_session = selected.clone();
    let status_for_session = status.clone();
    let output_for_session = output_selector.clone();
    apply_session.connect_clicked(move |_| {
        let Some(wallpaper) = selected_for_session.borrow().clone() else {
            status_for_session.set_label("Select a wallpaper first.");
            return;
        };
        let Some(output) = selected_output_name(&output_for_session) else {
            status_for_session.set_label("Choose an active display first.");
            return;
        };
        match apply_session_wallpaper(&wallpaper.path, &output) {
            Ok(()) => status_for_session.set_label("Wallpaper applied to the selected display."),
            Err(error) => status_for_session.set_label(&error),
        }
    });

    let set_lock = Button::with_label("Use for Genoa Lock");
    set_lock.add_css_class("suggested-action");
    set_lock.set_halign(Align::Start);
    let selected_for_lock = selected.clone();
    let status_for_lock = status.clone();
    set_lock.connect_clicked(move |_| {
        let Some(wallpaper) = selected_for_lock.borrow().clone() else {
            status_for_lock.set_label("Select a wallpaper first.");
            return;
        };
        match save_lock_wallpaper(&wallpaper.path) {
            Ok(()) => status_for_lock
                .set_label("Saved. Genoa Lock will use this wallpaper the next time it starts."),
            Err(error) => status_for_lock.set_label(&error),
        }
    });

    let display_row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(12)
        .build();
    display_row.append(&Label::new(Some("Display")));
    display_row.append(&output_selector);
    let button_row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(12)
        .build();
    button_row.append(&apply_session);
    button_row.append(&set_lock);
    (display_row, button_row)
}

fn active_output_selector(status: &Label) -> DropDown {
    let outputs = StringList::new(&[]);
    match active_output_names() {
        Ok(names) if names.is_empty() => {
            status.set_label("No active displays were reported by the compositor.");
        }
        Ok(names) => {
            for name in names {
                outputs.append(&name);
            }
        }
        Err(error) => status.set_label(&error),
    }
    let selector = DropDown::new(Some(outputs.clone()), None::<gtk4::Expression>);
    if outputs.n_items() > 0 {
        selector.set_selected(0);
    }
    selector
}

fn selected_output_name(selector: &DropDown) -> Option<String> {
    selector
        .selected_item()
        .and_downcast::<StringObject>()
        .map(|output| output.string().to_string())
}

impl WallpaperGallery {
    fn populate(&self, wallpapers: &[Wallpaper], query: &str) {
        let active_generation = self
            .generation
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        while let Some(child) = self.gallery.first_child() {
            self.gallery.remove(&child);
        }
        self.thumbnail_views.borrow_mut().clear();
        let query = query.trim().to_lowercase();
        let mut displayed = 0_usize;
        for wallpaper in wallpapers {
            if !query.is_empty() && !wallpaper.name.to_lowercase().contains(&query) {
                continue;
            }
            if displayed == MAX_VISIBLE_WALLPAPERS {
                break;
            }
            let thumbnail_id = self.next_thumbnail_id.get();
            self.next_thumbnail_id.set(thumbnail_id.saturating_add(1));
            let (button, preview) = wallpaper_button(
                wallpaper,
                Rc::clone(&self.selected),
                self.selected_label.clone(),
            );
            self.thumbnail_views
                .borrow_mut()
                .insert(thumbnail_id, preview);
            self.gallery.append(&button);
            let _ = self.thumbnail_tasks.send(ThumbnailTask {
                generation: active_generation,
                id: thumbnail_id,
                wallpaper: wallpaper.clone(),
            });
            displayed = displayed.saturating_add(1);
        }
        if displayed == 0 {
            self.gallery
                .append(&Label::new(Some("No matching wallpaper.")));
        }
    }
}

fn wallpaper_button(
    wallpaper: &Wallpaper,
    selected: Rc<RefCell<Option<Wallpaper>>>,
    selected_label: Label,
) -> (Button, Picture) {
    let content = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(0)
        .width_request(160)
        .hexpand(false)
        .vexpand(false)
        .build();
    let picture = Picture::new();
    picture.set_size_request(160, 100);
    picture.set_can_shrink(true);
    picture.set_hexpand(false);
    picture.set_vexpand(false);
    content.append(&picture);
    let button = Button::builder().child(&content).build();
    button.set_size_request(170, 110);
    let wallpaper = wallpaper.clone();
    button.connect_clicked(move |_| {
        selected.replace(Some(wallpaper.clone()));
        selected_label.set_label("Wallpaper selected.");
    });
    (button, picture)
}

fn start_thumbnail_loader(
    active_generation: Arc<AtomicU64>,
) -> (mpsc::Sender<ThumbnailTask>, mpsc::Receiver<ThumbnailResult>) {
    let (task_sender, task_receiver) = mpsc::channel::<ThumbnailTask>();
    let (result_sender, result_receiver) = mpsc::channel::<ThumbnailResult>();
    let _ = thread::Builder::new()
        .name("genoa-thumbnail-loader".to_string())
        .spawn(move || {
            while let Ok(task) = task_receiver.recv() {
                if active_generation.load(Ordering::Relaxed) != task.generation {
                    continue;
                }
                let thumbnail = decode_thumbnail(&task.wallpaper).ok();
                if active_generation.load(Ordering::Relaxed) != task.generation {
                    continue;
                }
                if result_sender
                    .send(ThumbnailResult {
                        generation: task.generation,
                        id: task.id,
                        thumbnail,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
    (task_sender, result_receiver)
}

fn receive_thumbnail_results(
    receiver: mpsc::Receiver<ThumbnailResult>,
    active_generation: Arc<AtomicU64>,
    thumbnail_views: Rc<RefCell<HashMap<u64, Picture>>>,
) {
    glib::timeout_add_local(Duration::from_millis(25), move || {
        loop {
            match receiver.try_recv() {
                Ok(result) => {
                    if result.generation != active_generation.load(Ordering::Relaxed) {
                        continue;
                    }
                    let Some(thumbnail) = result.thumbnail else {
                        continue;
                    };
                    let Some(picture) = thumbnail_views.borrow().get(&result.id).cloned() else {
                        continue;
                    };
                    let stride = usize::try_from(thumbnail.width)
                        .ok()
                        .and_then(|width| width.checked_mul(4));
                    let Some(stride) = stride else {
                        continue;
                    };
                    let bytes = glib::Bytes::from_owned(thumbnail.pixels);
                    let texture = gdk::MemoryTexture::new(
                        thumbnail.width,
                        thumbnail.height,
                        gdk::MemoryFormat::R8g8b8a8,
                        &bytes,
                        stride,
                    );
                    picture.set_paintable(Some(&texture));
                }
                Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
            }
        }
    });
}

fn apply_session_wallpaper(path: &Path, output: &str) -> Result<(), String> {
    validate_wallpaper(path)?;
    let compositor = if env::var_os("NIRI_SOCKET").is_some() {
        "niri"
    } else if env::var_os("SWAYSOCK").is_some() {
        "sway"
    } else {
        return Err("open Genoa Settings from a Niri or Sway session".to_string());
    };
    let executable = current_user_binary("wp-apply")?;
    let status = Command::new(executable)
        .args([path, Path::new(compositor), Path::new(output)])
        .status()
        .map_err(|error| format!("could not start the wallpaper helper: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("the wallpaper helper exited with {status}"))
    }
}

fn active_output_names() -> Result<Vec<String>, String> {
    if env::var_os("NIRI_SOCKET").is_some() {
        let output = Command::new("/usr/bin/niri")
            .args(["msg", "--json", "outputs"])
            .output()
            .map_err(|error| format!("could not query Niri displays: {error}"))?;
        if !output.status.success() {
            return Err("Niri did not return its active displays".to_string());
        }
        let outputs = serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .map_err(|error| format!("could not parse Niri displays: {error}"))?;
        let Some(outputs) = outputs.as_object() else {
            return Err("Niri returned an unexpected display list".to_string());
        };
        return Ok(outputs
            .iter()
            .filter(|(_, details)| {
                details
                    .get("current_mode")
                    .is_some_and(|mode| !mode.is_null())
                    && details
                        .get("logical")
                        .is_some_and(|logical| !logical.is_null())
            })
            .map(|(name, _)| name.clone())
            .collect());
    }
    if env::var_os("SWAYSOCK").is_some() {
        let output = Command::new("/usr/bin/swaymsg")
            .args(["-t", "get_outputs"])
            .output()
            .map_err(|error| format!("could not query Sway displays: {error}"))?;
        if !output.status.success() {
            return Err("Sway did not return its active displays".to_string());
        }
        let outputs = serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout)
            .map_err(|error| format!("could not parse Sway displays: {error}"))?;
        return Ok(outputs
            .into_iter()
            .filter(|output| {
                output.get("active").and_then(serde_json::Value::as_bool) == Some(true)
            })
            .filter_map(|output| {
                output
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .collect());
    }
    Err("open Genoa Settings from a Niri or Sway session".to_string())
}

fn current_user_binary(name: &str) -> Result<std::path::PathBuf, String> {
    let home = env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "HOME is unavailable".to_string())?;
    let executable = home.join(".cargo/bin").join(name);
    executable
        .is_file()
        .then_some(executable)
        .ok_or_else(|| format!("{name} is not installed"))
}

fn lock_and_sleep_page(
    active_profile: IdleProfile,
    settings: &IdleSettings,
    load_warning: Option<&str>,
) -> GtkBox {
    let page = page_container();
    page.append(&heading(
        "Lock and sleep",
        "Niri and Sway keep separate idle policies. The current session applies immediately; the other applies next time it starts.",
    ));

    let profile = profile_control("Edit idle policy for", active_profile);
    page.append(&profile.row);

    let dim = timeout_control("Dim display after", settings.dim_after_seconds);
    let lock = timeout_control("Lock session after", settings.lock_after_seconds);
    let display_off = timeout_control(
        "Turn displays off after",
        settings.display_off_after_seconds,
    );
    let suspend = timeout_control("Suspend after", settings.suspend_after_seconds);
    page.append(&dim.row);
    page.append(&lock.row);
    page.append(&display_off.row);
    page.append(&suspend.row);

    page.append(&section(
        "Fullscreen video",
        "Genoa honors native Wayland idle inhibition when an application requests it. This covers most native Wayland video players; behavior can vary for browsers, Flatpaks, and XWayland applications.",
    ));
    page.append(&section(
        "Builds and updates",
        "These controls prevent only system suspend. Your display may dim and the session may lock normally while a build or update runs.",
    ));
    let build_inhibit = suspend_inhibit_control(
        "Prevent suspend while compiling",
        settings.inhibit_suspend_while_building,
    );
    let update_inhibit = suspend_inhibit_control(
        "Prevent suspend during Genoa updates",
        settings.inhibit_suspend_while_updating,
    );
    page.append(&build_inhibit.row);
    page.append(&update_inhibit.row);

    let save = Button::with_label("Save lock and sleep settings");
    save.add_css_class("suggested-action");
    save.set_halign(Align::Start);
    let status = Label::builder().xalign(0.0).wrap(true).build();
    if let Some(warning) = load_warning {
        status.set_label(&format!(
            "The saved settings could not be used: {warning}. Showing safe defaults."
        ));
    }
    page.append(&save);
    page.append(&status);

    let controls = IdleControls {
        dim: dim.selector,
        lock: lock.selector,
        display_off: display_off.selector,
        suspend: suspend.selector,
        build_inhibit: build_inhibit.switch,
        update_inhibit: update_inhibit.switch,
    };
    configure_idle_profile_selection(&profile.selector, &status, active_profile, &controls);
    configure_idle_save(&save, &status, &profile.selector, active_profile, controls);

    page
}

fn configure_idle_save(
    save: &Button,
    status: &Label,
    profile_selector: &DropDown,
    active_profile: IdleProfile,
    controls: IdleControls,
) {
    let save_for_worker = save.clone();
    let status = status.clone();
    let profile_selector = profile_selector.clone();
    save.connect_clicked(move |_| {
        let profile = profile_from_selector(&profile_selector, active_profile);
        let settings = IdleSettings {
            dim_after_seconds: timeout_value(&controls.dim),
            lock_after_seconds: timeout_value(&controls.lock),
            display_off_after_seconds: timeout_value(&controls.display_off),
            suspend_after_seconds: timeout_value(&controls.suspend),
            inhibit_suspend_while_building: controls.build_inhibit.is_active(),
            inhibit_suspend_while_updating: controls.update_inhibit.is_active(),
        };
        if let Err(error) = settings.save_for(profile) {
            status.set_label(&error);
            return;
        }
        if profile != active_profile {
            status.set_label(&format!(
                "Saved. This policy will apply the next time you start a {} session.",
                profile_name(profile)
            ));
            return;
        }
        save_for_worker.set_sensitive(false);
        status.set_label("");
        let (sender, receiver) = mpsc::sync_channel(1);
        if let Err(error) = thread::Builder::new()
            .name("genoa-idle-restart".to_string())
            .spawn(move || {
                let _ = sender.send(restart_active_idle_service());
            })
        {
            status.set_label(&format!(
                "Saved, but could not start idle management: {error}"
            ));
            save_for_worker.set_sensitive(true);
            return;
        }
        let status_for_result = status.clone();
        let save_for_result = save_for_worker.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            match receiver.try_recv() {
                Ok(Ok(())) => {
                    status_for_result.set_label("Saved.");
                    save_for_result.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Ok(Err(error)) => {
                    status_for_result.set_label(&format!(
                        "Saved, but could not apply the idle policy: {error}"
                    ));
                    save_for_result.set_sensitive(true);
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    status_for_result.set_label("Saved, but idle management stopped unexpectedly.");
                    save_for_result.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            }
        });
    });
}

fn configure_idle_profile_selection(
    selector: &DropDown,
    status: &Label,
    active_profile: IdleProfile,
    controls: &IdleControls,
) {
    let status = status.clone();
    let controls = controls.clone();
    selector.connect_selected_notify(move |selector| {
        let profile = profile_from_selector(selector, active_profile);
        let (settings, warning) = IdleSettings::load_for(profile);
        set_idle_controls(&controls, &settings);
        match warning {
            Some(warning) => status.set_label(&format!(
                "The saved {} policy could not be used: {warning}. Showing safe defaults.",
                profile_name(profile)
            )),
            None => status.set_label(&format!("Showing {} settings.", profile_name(profile))),
        }
    });
}

fn set_idle_controls(controls: &IdleControls, settings: &IdleSettings) {
    set_timeout_value(&controls.dim, settings.dim_after_seconds);
    set_timeout_value(&controls.lock, settings.lock_after_seconds);
    set_timeout_value(&controls.display_off, settings.display_off_after_seconds);
    set_timeout_value(&controls.suspend, settings.suspend_after_seconds);
    controls
        .build_inhibit
        .set_active(settings.inhibit_suspend_while_building);
    controls
        .update_inhibit
        .set_active(settings.inhibit_suspend_while_updating);
}

fn profile_control(label: &str, profile: IdleProfile) -> ProfileControl {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(18)
        .hexpand(true)
        .build();
    let label = Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let choices = StringList::new(&["Niri", "Sway"]);
    let selector = DropDown::new(Some(choices), None::<gtk4::Expression>);
    selector.set_selected(match profile {
        IdleProfile::Niri => 0,
        IdleProfile::Sway => 1,
    });
    row.append(&label);
    row.append(&selector);
    ProfileControl { row, selector }
}

fn profile_from_selector(selector: &DropDown, fallback: IdleProfile) -> IdleProfile {
    match selector.selected() {
        0 => IdleProfile::Niri,
        1 => IdleProfile::Sway,
        _ => fallback,
    }
}

const fn profile_name(profile: IdleProfile) -> &'static str {
    match profile {
        IdleProfile::Niri => "Niri",
        IdleProfile::Sway => "Sway",
    }
}

struct ProfileControl {
    row: GtkBox,
    selector: DropDown,
}

#[derive(Clone)]
struct IdleControls {
    dim: DropDown,
    lock: DropDown,
    display_off: DropDown,
    suspend: DropDown,
    build_inhibit: Switch,
    update_inhibit: Switch,
}

struct TimeoutControl {
    row: GtkBox,
    selector: DropDown,
}

fn timeout_control(label: &str, seconds: u32) -> TimeoutControl {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(18)
        .hexpand(true)
        .build();
    let label = Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let choices = StringList::new(&[]);
    for minutes in TIMEOUT_MINUTES {
        choices.append(&format!(
            "{minutes} minute{}",
            if *minutes == 1 { "" } else { "s" }
        ));
    }
    let selector = DropDown::new(Some(choices), None::<gtk4::Expression>);
    set_timeout_value(&selector, seconds);
    row.append(&label);
    row.append(&selector);
    TimeoutControl { row, selector }
}

fn set_timeout_value(control: &DropDown, seconds: u32) {
    let minutes = seconds.div_ceil(60);
    let selected = TIMEOUT_MINUTES
        .iter()
        .position(|candidate| *candidate >= minutes)
        .unwrap_or(TIMEOUT_MINUTES.len().saturating_sub(1));
    control.set_selected(u32::try_from(selected).unwrap_or(0));
}

fn timeout_value(control: &DropDown) -> u32 {
    let selected = usize::try_from(control.selected()).unwrap_or(0);
    TIMEOUT_MINUTES
        .get(selected)
        .copied()
        .unwrap_or(TIMEOUT_MINUTES[0])
        .saturating_mul(60)
}

struct SuspendInhibitControl {
    row: GtkBox,
    switch: Switch,
}

fn preference_row(title: &str, description: &str, control: &Switch) -> GtkBox {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(18)
        .hexpand(true)
        .build();
    let text = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    text.append(
        &Label::builder()
            .label(title)
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    text.append(
        &Label::builder()
            .label(description)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build(),
    );
    row.append(&text);
    row.append(control);
    row
}

fn suspend_inhibit_control(label: &str, active: bool) -> SuspendInhibitControl {
    let row = GtkBox::builder()
        .orientation(Orientation::Horizontal)
        .spacing(18)
        .hexpand(true)
        .build();
    let label = Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let switch = Switch::builder().active(active).build();
    row.append(&label);
    row.append(&switch);
    SuspendInhibitControl { row, switch }
}

fn restart_active_idle_service() -> Result<(), String> {
    let (service, contents) = if env::var_os("NIRI_SOCKET").is_some() {
        ("genoa-niri-idle.service", NIRI_IDLE_UNIT)
    } else if env::var_os("SWAYSOCK").is_some() {
        ("genoa-sway-idle.service", SWAY_IDLE_UNIT)
    } else {
        return Err("open Genoa Settings from a Niri or Sway session".to_string());
    };
    ensure_idle_service(service, contents)?;
    run_systemctl(&["--user", "daemon-reload"])?;
    run_systemctl(&["--user", "restart", service])
}

fn ensure_idle_service(service: &str, contents: &str) -> Result<(), String> {
    let directory = config_home()?.join("systemd/user");
    fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let destination = directory.join(service);
    match fs::read_to_string(&destination) {
        Ok(existing) if existing == contents => return Ok(()),
        Ok(existing) if !existing.contains(MANAGED_IDLE_UNIT_MARKER) => {
            return Err(format!(
                "{} was changed outside Genoa and was left untouched; update it manually before applying this idle policy",
                destination.display()
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("could not read {}: {error}", destination.display())),
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(".genoa-idle-")
        .permissions(fs::Permissions::from_mode(0o644))
        .tempfile_in(&directory)
        .map_err(|error| format!("could not create a temporary service file: {error}"))?;
    temporary
        .write_all(contents.as_bytes())
        .map_err(|error| format!("could not write the idle service: {error}"))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("could not save the idle service: {error}"))?;
    temporary
        .persist(destination)
        .map_err(|error| format!("could not install the idle service: {}", error.error))?;
    Ok(())
}

fn config_home() -> Result<PathBuf, String> {
    match env::var_os("XDG_CONFIG_HOME") {
        Some(path) if !path.is_empty() => Ok(PathBuf::from(path)),
        _ => env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".config"))
            .ok_or_else(|| "HOME and XDG_CONFIG_HOME are unavailable".to_string()),
    }
}

fn run_systemctl(arguments: &[&str]) -> Result<(), String> {
    let status = Command::new("/usr/bin/systemctl")
        .args(arguments)
        .status()
        .map_err(|error| format!("could not start systemctl: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl exited with {status}"))
    }
}

fn page_container() -> GtkBox {
    GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(18)
        .hexpand(true)
        .vexpand(true)
        .build()
}

fn heading(title: &str, subtitle: &str) -> GtkBox {
    let container = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(8)
        .build();
    let title = Label::builder()
        .label(title)
        .xalign(0.0)
        .halign(Align::Start)
        .css_classes(["title-1"])
        .build();
    let subtitle = Label::builder()
        .label(subtitle)
        .xalign(0.0)
        .halign(Align::Start)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    container.append(&title);
    container.append(&subtitle);
    container
}

fn section(title: &str, body: &str) -> GtkBox {
    let container = GtkBox::builder()
        .orientation(Orientation::Vertical)
        .spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(16)
        .margin_end(16)
        .build();
    let title = Label::builder()
        .label(title)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let body = Label::builder().label(body).xalign(0.0).wrap(true).build();
    container.append(&title);
    container.append(&body);
    container
}

#[cfg(test)]
mod drawer_tests {
    use super::{AUTOMATIC_WIDGET_ID, assign_drawer_icon};

    #[test]
    fn reassigning_a_picture_preserves_order_and_automatic_icons() -> Result<(), String> {
        let mut items = Vec::new();
        assign_drawer_icon(&mut items, "btop", "terminal")?;
        assign_drawer_icon(&mut items, "discord", "bundled:games")?;
        assign_drawer_icon(&mut items, "btop", "bundled:games")?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].desktop_id, "btop");
        assert_eq!(items[0].widget_id, "bundled:games");
        assert_eq!(items[1].widget_id, AUTOMATIC_WIDGET_ID);
        Ok(())
    }

    #[test]
    fn dedicated_app_aliases_share_one_shortcut() -> Result<(), String> {
        let mut items = Vec::new();
        assign_drawer_icon(&mut items, "ledger-live", AUTOMATIC_WIDGET_ID)?;
        assert!(
            assign_drawer_icon(&mut items, "ledger-live-desktop", AUTOMATIC_WIDGET_ID).is_err()
        );
        assert_eq!(items.len(), 1);
        Ok(())
    }
}
