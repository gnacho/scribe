# Scribe - build, check e instalación de usuario
#
# Instala la aplicación SIN root bajo ~/.local (prefijo USER por defecto):
# binario, esquema GSettings, fichero .desktop, iconos y traducciones.
#
# Requisitos del sistema:
#   - Rust 1.85+ y cargo en el PATH (habitualmente ~/.cargo/bin)
#   - glib-compile-schemas (paquete glib2 / libglib2.0-dev)
#   - msgfmt (paquete gettext) para los catálogos de po/LINGUAS
#   - GTK4, libadwaita y GtkSourceView 5 con sus ficheros de desarrollo
#
# El esquema GSettings es OBLIGATORIO: sin él, la aplicación aborta al añadir
# claves nuevas (los ajustes no coinciden con lo compilado). `make install` lo
# copia a ~/.local/share/glib-2.0/schemas y lo recompila.
#
# Uso:
#   make build     # compila en modo release
#   make check     # cargo fmt + clippy + tests
#   make install   # build + instala en ~/.local

PREFIX ?= $(HOME)/.local
BINDIR := $(PREFIX)/bin
DATADIR := $(PREFIX)/share
SCHEMADIR := $(DATADIR)/glib-2.0/schemas
APPDIR := $(DATADIR)/applications
ICONDIR := $(DATADIR)/icons/hicolor
LOCALEDIR := $(DATADIR)/locale

CARGO ?= cargo

# El index.theme que instalaban la v0.3.18 y la v0.3.19 (ya no se distribuye):
# sirve para retirarlo de instalaciones viejas sin tocar uno ajeno (#128).
OUR_INDEX_SHA256 := d97f966a462665dd8d22f175f5846441fb151590ac81a5539941bc16371edd0d

# Respeta la config global de cargo (target-dir) en lugar de asumir ./target.
TARGET_DIR := $(shell $(CARGO) metadata --format-version=1 --no-deps --offline 2>/dev/null | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
ifeq ($(strip $(TARGET_DIR)),)
TARGET_DIR := target
endif
BIN := $(TARGET_DIR)/release/scribe

.PHONY: all build check check-gui check-gui-slow install install-vault locales appimage

all: build

build:
	$(CARGO) build --release

# Los tests que tocan preferencias miran el esquema GSettings del REPO y no el
# que haya instalado en la máquina: uno viejo no tiene las claves nuevas, y
# pedirle una clave que no existe no devuelve error, aborta el proceso (#274).
SCHEMA_TEST_DIR := $(TARGET_DIR)/test-schemas

check:
	$(CARGO) fmt --all --check
	$(CARGO) clippy --all-targets -- -D warnings
	mkdir -p "$(SCHEMA_TEST_DIR)"
	cp data/io.github.gnacho.Scribe.gschema.xml data/io.github.gnacho.ScribeVault.gschema.xml "$(SCHEMA_TEST_DIR)/"
	glib-compile-schemas "$(SCHEMA_TEST_DIR)"
	GSETTINGS_SCHEMA_DIR="$(abspath $(SCHEMA_TEST_DIR))" $(CARGO) test

# Los tests que abren una ventana (#301). `cargo test` no los ejecuta porque
# están marcados `#[ignore]`, y pasarle `--ignored` tampoco sirve: GTK solo se
# inicializa desde un hilo por proceso y libtest le da un hilo a cada test, así
# que a partir del segundo todos mueren con «Attempted to initialize GTK from
# two different threads». El guion los lanza de uno en uno, cada uno en su
# proceso, bajo un Xvfb y una sesión de D-Bus propias.
#
# Requisitos: xvfb-run (paquete xorg-server-xvfb) y dbus-run-session (dbus).
# Con gvfs instalado monta además `localtest://` para tests/gvfs.rs.
check-gui:
	xvfb-run -a -s "-screen 0 1400x900x24" dbus-run-session -- \
		sh scripts/check-gui.sh

# Lo mismo, incluyendo los dos binarios lentos: crash_stress tarda unos 11
# minutos y perf mide tiempos, que bajo Xvfb dependen de lo ocupada que esté
# la máquina.
check-gui-slow:
	INCLUIR_LENTOS=1 xvfb-run -a -s "-screen 0 1400x900x24" dbus-run-session -- \
		sh scripts/check-gui.sh

# Traducciones: compila todos los catálogos de po/LINGUAS al directorio de
# locale relativo al binario (<bin>/../share/locale). Cada aplicación tiene su
# dominio, con el mismo contenido (#338).
DOMAIN := scribe
install-vault: DOMAIN := scribe-vault
locales:
	@command -v msgfmt >/dev/null 2>&1 || { \
		echo "msgfmt no está instalado (paquete gettext)" >&2; exit 1; \
	}
	@while read -r lang; do \
		[ -n "$$lang" ] || continue; \
		mkdir -p "$(LOCALEDIR)/$$lang/LC_MESSAGES"; \
		msgfmt --check "po/$$lang.po" -o "$(LOCALEDIR)/$$lang/LC_MESSAGES/$(DOMAIN).mo"; \
	done < po/LINGUAS

install: build locales
	install -Dm755 "$(BIN)" "$(BINDIR)/scribe"
	install -Dm644 data/io.github.gnacho.Scribe.gschema.xml "$(SCHEMADIR)/io.github.gnacho.Scribe.gschema.xml"
	glib-compile-schemas "$(SCHEMADIR)"
	install -Dm644 data/io.github.gnacho.Scribe.desktop "$(APPDIR)/io.github.gnacho.Scribe.desktop"
	install -Dm644 data/icons/hicolor/scalable/apps/io.github.gnacho.Scribe.svg "$(ICONDIR)/scalable/apps/io.github.gnacho.Scribe.svg"
	# El simbólico va a symbolic/apps: la declara el index.theme de hicolor
	# del sistema y GTK también la escanea en instalaciones de usuario.
	install -Dm644 data/icons/hicolor/symbolic/apps/io.github.gnacho.Scribe-symbolic.svg "$(ICONDIR)/symbolic/apps/io.github.gnacho.Scribe-symbolic.svg"
	for icon in data/icons/hicolor/scalable/actions/*.svg; do \
		install -Dm644 "$$icon" "$(ICONDIR)/scalable/actions/$$(basename "$$icon")"; \
	done
	# NUNCA instalamos un index.theme propio dentro de hicolor (#128): en una
	# instalación de usuario redefine el tema hicolor entero (GTK solo vería
	# nuestras carpetas y el resto de apps pierde sus iconos) y con
	# PREFIX=/usr pisaría el index.theme del sistema.
	# La v0.3.18 y la v0.3.19 sí lo instalaban: si el que hay en el destino es
	# exactamente el nuestro (mismo sha256), se retira; uno ajeno no se toca.
	if [ -f "$(ICONDIR)/index.theme" ]; then \
		if [ "$$(sha256sum "$(ICONDIR)/index.theme" | cut -d' ' -f1)" = "$(OUR_INDEX_SHA256)" ]; then \
			rm -f "$(ICONDIR)/index.theme"; \
		else \
			echo "index.theme en $(ICONDIR) no es el de Scribe: no se toca" >&2; \
		fi; \
	fi
	# Refresco de caché (#114): si el destino tiene index.theme (instalación
	# de sistema) se regenera; si no, basta con retirar una caché obsoleta
	# porque sin caché GTK escanea el directorio directamente.
	if [ -f "$(ICONDIR)/index.theme" ]; then \
		gtk-update-icon-cache -f -t "$(ICONDIR)" >/dev/null 2>&1 || true; \
	else \
		rm -f "$(ICONDIR)/icon-theme.cache"; \
	fi

# Scribe Vault: el mismo árbol, otro binario y otro ID (ver Cargo.toml). Se
# instala aparte a propósito: quien solo quiere el editor no recibe una
# segunda aplicación en el menú. No comparte ningún fichero con Scribe: los
# iconos de acción van dentro del binario.
VAULT_BIN := $(TARGET_DIR)/release/scribe-vault
install-vault: build locales
	install -Dm755 "$(VAULT_BIN)" "$(BINDIR)/scribe-vault"
	install -Dm644 data/io.github.gnacho.ScribeVault.gschema.xml "$(SCHEMADIR)/io.github.gnacho.ScribeVault.gschema.xml"
	glib-compile-schemas "$(SCHEMADIR)"
	install -Dm644 data/io.github.gnacho.ScribeVault.desktop "$(APPDIR)/io.github.gnacho.ScribeVault.desktop"
	install -Dm644 data/icons/hicolor/scalable/apps/io.github.gnacho.ScribeVault.svg "$(ICONDIR)/scalable/apps/io.github.gnacho.ScribeVault.svg"
	install -Dm644 data/icons/hicolor/symbolic/apps/io.github.gnacho.ScribeVault-symbolic.svg "$(ICONDIR)/symbolic/apps/io.github.gnacho.ScribeVault-symbolic.svg"
	install -Dm644 data/io.github.gnacho.ScribeVault.metainfo.xml "$(DATADIR)/metainfo/io.github.gnacho.ScribeVault.metainfo.xml"
	rm -f "$(ICONDIR)/icon-theme.cache"

# AppImage para uso fuera de la distro de compilación. Necesita appimagetool
# en el PATH o en APPIMAGETOOL (ver packaging/appimage/build-appimage.sh).
appimage: build
	VERSION="$$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"; \
	packaging/appimage/build-appimage.sh "$(BIN)" "$$VERSION"; \
	packaging/appimage/build-appimage.sh "$(VAULT_BIN)" "$$VERSION"
