//! Ventana de preferencias (AdwPreferencesWindow), organizada por páginas
//! según las HIG de GNOME: apariencia, editor y exportación.

use gettextrs::gettext;
use gio::prelude::*;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

use crate::settings::{
    gtk_hides_invisible_safely, AppSettings, ExportColorScheme, ExportMonoFont, ExportOrientation,
    ExportPageSize, ExportTemplate, ExportTheme, FontFamily, MarkupVisibility,
};

fn spin(title: &str, subtitle: &str, adj: &gtk4::Adjustment, digits: u32) -> adw::SpinRow {
    adw::SpinRow::builder()
        .title(title)
        .subtitle(subtitle)
        .adjustment(adj)
        .digits(digits)
        .build()
}

fn combo_i18n(title: &str, subtitle: &str, options: &[String], selected: u32) -> adw::ComboRow {
    let refs: Vec<&str> = options.iter().map(String::as_str).collect();
    adw::ComboRow::builder()
        .title(title)
        .subtitle(subtitle)
        .model(&gtk4::StringList::new(&refs))
        .selected(selected)
        .build()
}

/// `apply` se invoca tras cada cambio para que la ventana relea los ajustes.
pub fn present(parent: &adw::ApplicationWindow, settings: &Rc<AppSettings>, apply: Rc<dyn Fn()>) {
    let window = adw::PreferencesWindow::builder()
        .transient_for(parent)
        .modal(true)
        .search_enabled(true)
        .build();

    window.add(&appearance_page(settings, &apply));
    window.add(&editor_page(settings, &apply));
    window.add(&export_page(settings, &apply));
    window.present();
}

fn appearance_page(settings: &Rc<AppSettings>, apply: &Rc<dyn Fn()>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Appearance"))
        .icon_name("preferences-desktop-appearance-symbolic")
        .build();

    let theme_group = adw::PreferencesGroup::builder()
        .title(gettext("Theme"))
        .build();
    let theme = combo_i18n(
        &gettext("Color scheme"),
        &gettext("Follows the system unless you force one"),
        &[gettext("System"), gettext("Light"), gettext("Dark")],
        settings.color_scheme_index(),
    );
    theme_group.add(&theme);

    // Temas: automático + integrados (los de usuario se anaden en el PR C).
    let mut opciones: Vec<(String, String)> = vec![(
        "auto".into(),
        gettext("Automatic (follows the color scheme)"),
    )];
    for tema in crate::tema::Tema::integrados() {
        opciones.push((tema.id, tema.nombre));
    }
    let usuarios = crate::tema::Tema::temas_de_usuario(
        &crate::tema::Tema::dir_usuario(),
        &crate::tema::Tema::claro(),
    );
    for tema in usuarios {
        opciones.push((tema.id.clone(), tema.nombre.clone()));
    }
    let tema_actual = settings.theme();
    let seleccion = opciones
        .iter()
        .position(|(id, _)| *id == tema_actual)
        .unwrap_or(0) as u32;
    let nombres: Vec<String> = opciones.iter().map(|(_, n)| n.clone()).collect();
    let texto_tema = combo_i18n(
        &gettext("Text theme"),
        &gettext("Semantic colors of the document, applied live"),
        &nombres,
        seleccion,
    );
    {
        let settings = settings.clone();
        let apply = apply.clone();
        let opciones = opciones.clone();
        texto_tema.connect_selected_notify(move |fila| {
            let indice = fila.selected() as usize;
            if let Some((id, _)) = opciones.get(indice) {
                settings.set_theme(id);
                apply();
            }
        });
    }
    theme_group.add(&texto_tema);

    // Esquema de GtkSourceView del texto base y el fondo (issue #227). El id
    // vacío significa "automático" (Adwaita claro/oscuro según el esquema).
    let manager = gtksourceview5::StyleSchemeManager::default();
    let mut esquemas: Vec<(String, String)> = vec![(String::new(), gettext("Automatic"))];
    for id in manager.scheme_ids() {
        // Los esquemas que Scribe genera para sus temas (#297) no son una
        // opción de esta lista: son el tema de al lado, y ofrecerlos dos
        // veces con nombres distintos solo confunde.
        if id.starts_with("scribe-tema-") {
            continue;
        }
        if let Some(scheme) = manager.scheme(&id) {
            esquemas.push((id.to_string(), scheme.name().to_string()));
        }
    }
    let esquema_actual = settings.source_scheme();
    let seleccion_esquema = esquemas
        .iter()
        .position(|(id, _)| *id == esquema_actual)
        .unwrap_or(0) as u32;
    let nombres_esquema: Vec<String> = esquemas.iter().map(|(_, n)| n.clone()).collect();
    let texto_esquema = combo_i18n(
        &gettext("Style scheme"),
        &gettext("Document text and background colour"),
        &nombres_esquema,
        seleccion_esquema,
    );
    {
        let settings = settings.clone();
        let apply = apply.clone();
        let esquemas = esquemas.clone();
        texto_esquema.connect_selected_notify(move |fila| {
            let indice = fila.selected() as usize;
            if let Some((id, _)) = esquemas.get(indice) {
                settings.set_source_scheme(id);
                apply();
            }
        });
    }
    // El fondo y el texto base tienen un solo dueño (#295, #297). Con un tema
    // de texto elegido, los pone el tema, así que esta fila se apaga en vez
    // de quedarse viva sin efecto: de lo contrario se podía dejar un tema
    // oscuro sobre un esquema claro y acabar con el texto ilegible.
    let mandan_los_temas = {
        let texto_esquema = texto_esquema.clone();
        move |tema: &str| {
            let suyo = tema != "auto";
            texto_esquema.set_sensitive(!suyo);
            texto_esquema.set_subtitle(&if suyo {
                gettext("The text theme sets it")
            } else {
                gettext("Document text and background colour")
            });
        }
    };
    mandan_los_temas(&settings.theme());
    {
        let settings = settings.clone();
        texto_tema.connect_selected_notify(move |_| mandan_los_temas(&settings.theme()));
    }
    theme_group.add(&texto_esquema);
    page.add(&theme_group);

    let text_group = adw::PreferencesGroup::builder()
        .title(gettext("Text"))
        .description(gettext("Code and tables always use a monospaced font"))
        .build();

    let family = combo_i18n(
        &gettext("Font family"),
        &gettext("Document body"),
        &[
            gettext("Sans (Cantarell)"),
            gettext("Serif"),
            gettext("Monospace"),
        ],
        settings.font_family().index(),
    );
    let size = spin(
        &gettext("Size"),
        &gettext("Pixels"),
        &gtk4::Adjustment::new(settings.font_size() as f64, 9.0, 40.0, 1.0, 2.0, 0.0),
        0,
    );
    let spacing = spin(
        &gettext("Line spacing"),
        &gettext("Multiplier on the font size"),
        &gtk4::Adjustment::new(settings.line_spacing(), 1.0, 3.0, 0.1, 0.1, 0.0),
        1,
    );
    let column = spin(
        &gettext("Column width"),
        &gettext("Maximum text width, in pixels"),
        &gtk4::Adjustment::new(
            settings.column_width() as f64,
            480.0,
            1400.0,
            20.0,
            50.0,
            0.0,
        ),
        0,
    );
    for row in [&size, &spacing, &column] {
        text_group.add(row);
    }
    text_group.add(&family);
    page.add(&text_group);

    {
        let settings = settings.clone();
        let apply = apply.clone();
        theme.connect_selected_notify(move |row| {
            settings.set_color_scheme_index(row.selected());
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        family.connect_selected_notify(move |row| {
            settings.set_font_family(FontFamily::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        size.connect_value_notify(move |row| {
            settings.set_font_size(row.value() as i32);
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        spacing.connect_value_notify(move |row| {
            settings.set_line_spacing(row.value());
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        column.connect_value_notify(move |row| {
            settings.set_column_width(row.value() as i32);
            apply();
        });
    }

    page
}

fn editor_page(settings: &Rc<AppSettings>, apply: &Rc<dyn Fn()>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Editor"))
        .icon_name("document-edit-symbolic")
        .build();

    let markup_group = adw::PreferencesGroup::builder()
        .title(gettext("Markup"))
        .description(gettext(
            "What to do with asterisks, hash marks and URLs while you write",
        ))
        .build();
    // Mientras `gtk_hides_invisible_safely()` sea falso (mitigación de
    // GNOME/gtk#8346) solo existen dos comportamientos reales: las marcas
    // encogidas (tag `syn_shrink`, invisibles) o atenuadas. No hay revelado
    // por línea, así que «ocultar» y «al enfocar» serían la misma opción: se
    // ofrece un interruptor con lenguaje de usuario en vez de un desplegable
    // con tres entradas y una nota de mantenimiento. Con un GTK sano vuelve
    // el desplegable completo.
    if gtk_hides_invisible_safely() {
        let markup = combo_i18n(
            &gettext("Markdown marks"),
            &gettext("“On focus” reveals them only on the cursor line"),
            &[
                gettext("Always hide"),
                gettext("Show on focus"),
                gettext("Always dim"),
            ],
            settings.markup_visibility().index(),
        );
        {
            let settings = settings.clone();
            let apply = apply.clone();
            markup.connect_selected_notify(move |row| {
                settings.set_markup_visibility(MarkupVisibility::from_index(row.selected()));
                apply();
            });
        }
        markup_group.add(&markup);
    } else {
        let markup = adw::SwitchRow::builder()
            .title(gettext("Hide Markdown marks"))
            .subtitle(gettext(
                "Asterisks, hashes and URLs disappear while you write. Off keeps them dimmed instead.",
            ))
            .active(matches!(
                settings.markup_visibility(),
                MarkupVisibility::Hidden | MarkupVisibility::Focus
            ))
            .build();
        {
            let settings = settings.clone();
            let apply = apply.clone();
            markup.connect_active_notify(move |row| {
                settings.set_markup_visibility(if row.is_active() {
                    MarkupVisibility::Hidden
                } else {
                    MarkupVisibility::Dim
                });
                apply();
            });
        }
        markup_group.add(&markup);
    }
    page.add(&markup_group);

    let writing_group = adw::PreferencesGroup::builder()
        .title(gettext("Writing"))
        .build();
    let lists = adw::SwitchRow::builder()
        .title(gettext("Continue lists"))
        .subtitle(gettext(
            "Enter repeats the dash or number; on an empty item, it closes the list",
        ))
        .active(settings.continue_lists())
        .build();
    // El modo foco, la máquina de escribir y el desplazamiento sincronizado
    // NO están aquí (#295). Son modos de vista: se encienden y se apagan
    // mientras se escribe, viven en el menú con su atajo y salen marcados
    // allí. Tenerlos además como interruptor obligaba a sincronizar las dos
    // caras del mismo estado, y a quien abría Preferencias le tocaba leer
    // tres filas que ya había visto en el menú.
    let spellcheck = adw::SwitchRow::builder()
        .title(gettext("Spell checking"))
        .subtitle(gettext(
            "Underlines misspelt words; right-click offers fixes",
        ))
        .active(settings.spellcheck())
        .build();
    let tabs = spin(
        &gettext("Tab width"),
        &gettext("Spaces per indent level"),
        &gtk4::Adjustment::new(settings.tab_width() as f64, 2.0, 8.0, 1.0, 1.0, 0.0),
        0,
    );
    for row in [&lists, &spellcheck] {
        writing_group.add(row);
    }
    writing_group.add(&tabs);
    page.add(&writing_group);

    let save_group = adw::PreferencesGroup::builder()
        .title(gettext("Saving"))
        .build();
    let autosave = adw::SwitchRow::builder()
        .title(gettext("Autosave"))
        .subtitle(gettext("Only when the document already has a file"))
        .active(settings.autosave())
        .build();
    let interval = spin(
        &gettext("Interval"),
        &gettext("Seconds between saves"),
        &gtk4::Adjustment::new(
            settings.autosave_interval() as f64,
            5.0,
            600.0,
            5.0,
            15.0,
            0.0,
        ),
        0,
    );
    interval.set_sensitive(settings.autosave());
    save_group.add(&autosave);
    save_group.add(&interval);
    page.add(&save_group);

    let history_group = adw::PreferencesGroup::builder()
        .title(gettext("History"))
        .build();
    let clear_button = gtk4::Button::builder()
        .label(gettext("Clear"))
        .valign(gtk4::Align::Center)
        .css_classes(vec!["destructive-action".to_string()])
        .build();
    let clear_row = adw::ActionRow::builder()
        .title(gettext("Recent documents"))
        .subtitle(gettext("Clears the list shown in the sidebar"))
        .activatable_widget(&clear_button)
        .build();
    clear_row.add_suffix(&clear_button);
    history_group.add(&clear_row);
    page.add(&history_group);

    {
        let settings = settings.clone();
        let apply = apply.clone();
        clear_button.connect_clicked(move |button| {
            settings.clear_recent_files();
            button.set_sensitive(false);
            apply();
        });
    }

    for (row, setter) in [
        (
            &lists,
            Box::new(|s: &AppSettings, v: bool| s.set_continue_lists(v))
                as Box<dyn Fn(&AppSettings, bool)>,
        ),
        (
            &spellcheck,
            Box::new(|s: &AppSettings, v: bool| s.set_spellcheck(v)),
        ),
    ] {
        let settings = settings.clone();
        let apply = apply.clone();
        row.connect_active_notify(move |row| {
            setter(&settings, row.is_active());
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        tabs.connect_value_notify(move |row| {
            settings.set_tab_width(row.value() as i32);
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        let interval_row = interval.clone();
        autosave.connect_active_notify(move |row| {
            settings.set_autosave(row.is_active());
            interval_row.set_sensitive(row.is_active());
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        interval.connect_value_notify(move |row| {
            settings.set_autosave_interval(row.value() as i32);
            apply();
        });
    }

    page
}

/// Descripción de la hoja de estilo elegida para la fila de preferencias.
/// Texto de la fila de hoja de estilo: la ruta elegida o el aviso de que no
/// hay ninguna.
fn describir_hoja(settings: &AppSettings) -> String {
    match settings.export_css_path() {
        Some(ruta) => ruta.display().to_string(),
        None => gettext("None"),
    }
}

/// Refresca la fila de la hoja de estilo tras elegirla o quitarla.
fn refrescar_hoja(fila: &adw::ActionRow, quitar: &gtk4::Button, settings: &AppSettings) {
    fila.set_subtitle(&describir_hoja(settings));
    quitar.set_sensitive(settings.export_css_path().is_some());
}

fn export_page(settings: &Rc<AppSettings>, apply: &Rc<dyn Fn()>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Export"))
        .icon_name("document-print-symbolic")
        .build();

    let group = adw::PreferencesGroup::builder()
        .title(gettext("PDF"))
        .description(gettext(
            "These settings apply to PDF export only, not to the editor view",
        ))
        .build();

    let template = combo_i18n(
        &gettext("Template"),
        &gettext("Page layout preset; Custom uses the settings below"),
        &[
            gettext("Custom"),
            gettext("Article"),
            gettext("Manuscript"),
            gettext("Letter"),
            gettext("Compact"),
        ],
        settings.export_template().index(),
    );
    // «Colores de impresión» y no «Esquema de color» (#295): ese nombre ya es
    // el del claro/oscuro de la aplicación, en Apariencia. Dos filas con el
    // mismo título y distinto significado se confunden en cuanto no se tienen
    // las dos páginas delante.
    let scheme = combo_i18n(
        &gettext("Print colours"),
        &gettext("Monochrome prints everything in black on white"),
        &[
            gettext("System"),
            gettext("Light"),
            gettext("Dark"),
            gettext("Monochrome"),
        ],
        settings.export_color_scheme().index(),
    );
    let family = combo_i18n(
        &gettext("Font family"),
        &gettext("Document body"),
        &[
            gettext("Sans (Cantarell)"),
            gettext("Serif"),
            gettext("Monospace"),
        ],
        settings.export_font_family().index(),
    );
    let size = spin(
        &gettext("Font size"),
        &gettext("Points"),
        &gtk4::Adjustment::new(settings.export_font_size() as f64, 8.0, 24.0, 1.0, 2.0, 0.0),
        0,
    );
    let mono = combo_i18n(
        &gettext("Monospace font"),
        &gettext("Used for code blocks and tables"),
        &[
            "Adwaita Mono".to_string(),
            "Source Code Pro".to_string(),
            "Fira Mono".to_string(),
        ],
        settings.export_mono_font().index(),
    );
    let page_size = combo_i18n(
        &gettext("Page size"),
        &gettext("Paper"),
        &["A4".to_string(), "Letter".to_string()],
        settings.export_page_size().index(),
    );
    let orientation = combo_i18n(
        &gettext("Orientation"),
        &gettext("Paper orientation"),
        &[gettext("Portrait"), gettext("Landscape")],
        settings.export_orientation().index(),
    );
    let indice = adw::SwitchRow::builder()
        .title(gettext("Table of contents"))
        .subtitle(gettext(
            "Starts the PDF with the headings and the page where each one falls",
        ))
        .active(settings.export_toc())
        .build();

    let tema = combo_i18n(
        &gettext("PDF theme"),
        &gettext("Typography and colours on top of the template"),
        &[
            gettext("None"),
            gettext("Sepia"),
            gettext("High contrast"),
            gettext("Technical"),
            gettext("Academic"),
        ],
        settings.export_theme().index(),
    );
    let estilos = adw::ActionRow::builder()
        .title(gettext("Stylesheet"))
        .subtitle(describir_hoja(settings))
        .build();
    let cargar_estilos = gtk4::Button::builder()
        .label(gettext("Load…"))
        .valign(gtk4::Align::Center)
        .build();
    let quitar_estilos = gtk4::Button::builder()
        .icon_name("edit-clear-symbolic")
        .tooltip_text(gettext("Use the template as is"))
        .valign(gtk4::Align::Center)
        .build();
    quitar_estilos.set_sensitive(settings.export_css_path().is_some());
    estilos.add_suffix(&cargar_estilos);
    estilos.add_suffix(&quitar_estilos);

    // Los ajustes granulares solo mandan con la plantilla Custom.
    let granulares: Vec<gtk4::Widget> = vec![
        scheme.clone().upcast(),
        family.clone().upcast(),
        size.clone().upcast(),
        mono.clone().upcast(),
    ];
    for row in &granulares {
        row.set_sensitive(settings.export_template() == ExportTemplate::Custom);
    }

    group.add(&template);
    group.add(&indice);
    for row in [
        page_size.upcast_ref::<gtk4::Widget>(),
        orientation.upcast_ref::<gtk4::Widget>(),
        scheme.upcast_ref::<gtk4::Widget>(),
        family.upcast_ref::<gtk4::Widget>(),
        size.upcast_ref::<gtk4::Widget>(),
        mono.upcast_ref::<gtk4::Widget>(),
    ] {
        group.add(row);
    }
    page.add(&group);

    let grupo_color = adw::PreferencesGroup::builder()
        .title(gettext("Typography and colour"))
        .description(gettext(
            "A theme changes type and colours on top of the template. Your own stylesheet is applied last, so it wins over both",
        ))
        .build();
    grupo_color.add(&tema);
    grupo_color.add(&estilos);
    page.add(&grupo_color);

    {
        let settings = settings.clone();
        let apply = apply.clone();
        let granulares = granulares.clone();
        template.connect_selected_notify(move |row| {
            let plantilla = ExportTemplate::from_index(row.selected());
            settings.set_export_template(plantilla);
            for fila in &granulares {
                fila.set_sensitive(plantilla == ExportTemplate::Custom);
            }
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        scheme.connect_selected_notify(move |row| {
            settings.set_export_color_scheme(ExportColorScheme::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        family.connect_selected_notify(move |row| {
            settings.set_export_font_family(FontFamily::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        size.connect_value_notify(move |row| {
            settings.set_export_font_size(row.value() as i32);
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        mono.connect_selected_notify(move |row| {
            settings.set_export_mono_font(ExportMonoFont::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        page_size.connect_selected_notify(move |row| {
            settings.set_export_page_size(ExportPageSize::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        orientation.connect_selected_notify(move |row| {
            settings.set_export_orientation(ExportOrientation::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        tema.connect_selected_notify(move |row| {
            settings.set_export_theme(ExportTheme::from_index(row.selected()));
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        indice.connect_active_notify(move |row| {
            settings.set_export_toc(row.is_active());
            apply();
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        let estilos = estilos.clone();
        let quitar = quitar_estilos.clone();
        cargar_estilos.connect_clicked(move |boton| {
            let ventana = boton.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let filtro = gtk4::FileFilter::new();
            filtro.set_name(Some(&gettext("CSS stylesheets")));
            filtro.add_suffix("css");
            let filtros = gio::ListStore::new::<gtk4::FileFilter>();
            filtros.append(&filtro);
            let dialog = gtk4::FileDialog::builder()
                .title(gettext("Choose a stylesheet"))
                .filters(&filtros)
                .build();
            let settings = settings.clone();
            let apply = apply.clone();
            let estilos = estilos.clone();
            let quitar = quitar.clone();
            dialog.open(ventana.as_ref(), gio::Cancellable::NONE, move |resultado| {
                let fichero = match resultado {
                    Ok(fichero) => fichero,
                    Err(error) => {
                        eprintln!("No se pudo elegir la hoja de estilo: {error}");
                        return;
                    }
                };
                let Some(ruta) = fichero.path() else {
                    // La hoja se lee con `std::fs`, así que una ubicación sin
                    // ruta local no vale. Antes se descartaba sin avisar y la
                    // elección del usuario no tenía ningún efecto (#250).
                    eprintln!(
                        "La hoja de estilo tiene que estar en este equipo: {}",
                        fichero.uri()
                    );
                    return;
                };
                settings.set_export_css_path(Some(&ruta));
                refrescar_hoja(&estilos, &quitar, &settings);
                apply();
            });
        });
    }
    {
        let settings = settings.clone();
        let apply = apply.clone();
        let estilos = estilos.clone();
        let fila = quitar_estilos.clone();
        quitar_estilos.connect_clicked(move |_| {
            settings.set_export_css_path(None);
            refrescar_hoja(&estilos, &fila, &settings);
            apply();
        });
    }

    page
}
