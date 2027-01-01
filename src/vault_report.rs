//! Informe de enlaces del vault que no llevan a ninguna parte (#284).
//!
//! La fase 3 pinta de rojo el enlace roto que se está mirando, que avisa de
//! lo que se acaba de escribir mal. Lo que falta es la otra dirección: los
//! enlaces escritos hace meses a los que nadie ha vuelto. Un vault se pudre
//! en silencio, por renombrados y borrados hechos desde el gestor de
//! ficheros, y el rojo solo aparece si uno acierta a reabrir la nota.
//!
//! Va en un diálogo bajo demanda y no en la barra lateral: es algo que se
//! mira de vez en cuando, no mientras se escribe, y la barra ya está llena.

use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Cómo ir a donde está escrito un enlace: su fichero y su línea.
pub type AbrirEnLinea = Rc<dyn Fn(&Path, u32)>;

/// Un sitio donde está escrito un enlace que no lleva a ninguna parte.
pub struct Aparicion {
    /// Ruta de la nota dentro del vault, que es como se la llama en la lista.
    pub nota: String,
    pub path: PathBuf,
    /// 1-based, como la cuenta el editor.
    pub linea: usize,
    /// La línea entera, para reconocer el enlace sin tener que ir a verlo.
    pub contexto: String,
}

/// Una nota que falta, con todos los sitios desde los que se la enlaza.
pub struct Roto {
    pub destino: String,
    pub apariciones: Vec<Aparicion>,
}

/// Abre el informe.
///
/// Las dos acciones que ofrece, crear la nota que falta e ir a donde está
/// escrito el enlace, llevan a otro sitio: `crear` abre la nota recién
/// creada y `abrir` salta a la línea. Por eso las dos cierran el diálogo en
/// vez de refrescar la lista: dejarlo encima taparía justo aquello a lo que
/// se acaba de ir.
pub fn present(
    parent: &adw::ApplicationWindow,
    rotos: Vec<Roto>,
    crear: Rc<dyn Fn(&str)>,
    abrir: AbrirEnLinea,
) {
    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(gettext("Links That Lead Nowhere"))
        .default_width(620)
        .default_height(560)
        .build();

    let vista = adw::ToolbarView::new();
    vista.add_top_bar(&adw::HeaderBar::new());
    if rotos.is_empty() {
        vista.set_content(Some(&nada_roto()));
    } else {
        vista.set_content(Some(&lista(&rotos, &window, crear, abrir)));
    }
    window.set_content(Some(&vista));
    window.present();
}

/// Lo que se ve cuando no hay nada roto. Un informe vacío que se abre en una
/// lista en blanco deja la duda de si ha llegado a mirar.
fn nada_roto() -> adw::StatusPage {
    adw::StatusPage::builder()
        .icon_name("emblem-ok-symbolic")
        .title(gettext("Every link leads somewhere"))
        .description(gettext(
            "No wikilink in the vault points at a missing note.",
        ))
        .vexpand(true)
        .build()
}

fn lista(
    rotos: &[Roto],
    window: &adw::Window,
    crear: Rc<dyn Fn(&str)>,
    abrir: AbrirEnLinea,
) -> gtk4::ScrolledWindow {
    let sitios: usize = rotos.iter().map(|r| r.apariciones.len()).sum();
    // Sin título: el recuento ya está arriba, y un encabezado que dijese
    // «faltan varias notas» encima de la lista de notas que faltan solo
    // ocuparía sitio.
    let grupo = adw::PreferencesGroup::builder()
        .description(gettext(
            "Creating a missing note mends every link that points at it.",
        ))
        .build();

    for roto in rotos {
        let fila = adw::ExpanderRow::builder()
            .title(glib_escape(&roto.destino))
            // Con el número y no con un «varios»: saber que una nota se
            // enlaza desde siete sitios es justo lo que dice si merece la
            // pena crearla o borrar los enlaces.
            .subtitle(con_n(
                ngettext(
                    "Linked from {n} place",
                    "Linked from {n} places",
                    roto.apariciones.len() as u32,
                ),
                roto.apariciones.len() as u32,
            ))
            .build();

        // Crear la nota arregla de una vez todos los enlaces que la señalan,
        // que es la razón de agrupar por destino en vez de listar cada
        // aparición por su cuenta.
        let boton = gtk4::Button::builder()
            .label(gettext("Create"))
            .valign(gtk4::Align::Center)
            .tooltip_text(gettext("Create the missing note"))
            .build();
        boton.add_css_class("flat");
        {
            let crear = crear.clone();
            let destino = roto.destino.clone();
            let window = window.clone();
            boton.connect_clicked(move |_| {
                // Crearla la abre en una pestaña, así que el diálogo sobra.
                window.close();
                crear(&destino);
            });
        }
        fila.add_suffix(&boton);

        for aparicion in &roto.apariciones {
            let sitio = adw::ActionRow::builder()
                .title(glib_escape(&aparicion.nota))
                .subtitle(glib_escape(&format!(
                    "{}: {}",
                    // Se dice el número de línea aunque el contexto ya enseñe
                    // el texto: en una nota larga, el mismo enlace puede estar
                    // escrito varias veces.
                    gettext_linea(aparicion.linea),
                    aparicion.contexto
                )))
                .activatable(true)
                .build();
            sitio.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
            // Marca para poder distinguir estas filas de la que AdwExpanderRow
            // se fabrica por dentro para su propia cabecera, que es también
            // una fila y tiene el mismo título que el grupo.
            sitio.add_css_class("scribe-unresolved-place");
            {
                let abrir = abrir.clone();
                let path = aparicion.path.clone();
                let linea = aparicion.linea as u32;
                let window = window.clone();
                sitio.connect_activated(move |_| {
                    // Se ha pedido ir a un sitio: dejar el diálogo encima
                    // taparía justo lo que se iba a mirar.
                    window.close();
                    abrir(&path, linea.max(1));
                });
            }
            fila.add_row(&sitio);
        }

        grupo.add(&fila);
    }

    let pagina = adw::PreferencesPage::new();
    pagina.add(&grupo);
    // El recuento va abajo y no en el título: el título dice qué es esto, y
    // la cuenta exacta solo importa cuando ya se está mirando la lista.
    pagina.set_description(&format!(
        "{} · {}",
        con_n(
            ngettext("{n} missing note", "{n} missing notes", rotos.len() as u32),
            rotos.len() as u32,
        ),
        con_n(
            ngettext("{n} broken link", "{n} broken links", sitios as u32),
            sitios as u32,
        ),
    ));

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&pagina)
        .build()
}

/// «Line 12», traducible aparte para que el número no se cuele dentro de la
/// cadena y obligue a traducir una por cada línea posible.
fn gettext_linea(linea: usize) -> String {
    gettext("Line {n}").replace("{n}", &linea.to_string())
}

/// Mete el número en la cadena ya traducida.
///
/// El `ngettext` se escribe en cada sitio con sus literales a la vista, y no
/// dentro de este ayudante, porque xgettext solo extrae lo que ve escrito: un
/// ayudante que recibiese las dos formas por parámetro dejaría las cadenas
/// fuera del catálogo y sin traducir.
fn con_n(plantilla: String, n: u32) -> String {
    plantilla.replace("{n}", &n.to_string())
}

/// Las filas de libadwaita interpretan markup de Pango, así que un título que
/// venga del vault con un `&` o un `<` del usuario rompería la fila.
fn glib_escape(texto: &str) -> String {
    gtk4::glib::markup_escape_text(texto).to_string()
}
