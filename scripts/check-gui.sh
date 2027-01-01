#!/bin/sh
# Ejecuta los tests que necesitan un display, uno por proceso (#301).
#
# Están marcados `#[ignore]` porque abren una ventana, así que `cargo test` no
# los toca, y hasta ahora nada más los tocaba tampoco: ni el Makefile ni CI.
# Eran documentación que nadie comprobaba.
#
# No basta con pasar `--ignored`: GTK solo se puede inicializar desde un hilo
# por proceso, libtest le da a cada test su propio hilo, y el primero que
# arranca se queda con GTK, así que todos los demás del mismo binario mueren
# con «Attempted to initialize GTK from two different threads». `--test-threads=1`
# tampoco vale: sigue habiendo un hilo nuevo por test, de uno en uno. Lo que
# funciona es un proceso por test, que es lo que hace este guion con `--exact`.
#
# Los nombres no se mantienen a mano: se le preguntan a cada binario con
# `--list --ignored`, así que un test nuevo entra solo.
#
# Uso:
#   make check-gui                 # todo menos lo lento
#   make check-gui-slow            # también crash_stress y perf
#   scripts/check-gui.sh <filtro>  # solo los binarios que casen con el filtro
set -eu

CARGO="${CARGO:-cargo}"
RAIZ=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$RAIZ"

# Binarios lentos: `crash_stress` tarda 11 minutos en release él solo, y `perf`
# mide tiempos, que bajo xvfb y con la máquina ocupada no dice gran cosa. Van
# aparte para que la ejecución normal sea algo que de verdad se lance.
TODOS_LENTOS="crash_stress perf"
LENTOS="$TODOS_LENTOS"
if [ "${INCLUIR_LENTOS:-0}" = "1" ]; then
    LENTOS=""
fi
FILTRO="${1:-}"

# ---- entorno aislado -------------------------------------------------------
# Un test que usa AppSettings escribe en los ajustes DE VERDAD del usuario si
# se le deja, y los documentos de prueba dejan recientes y copias de
# recuperación. Todo va a un directorio de usar y tirar.
TMP=$(mktemp -d "${TMPDIR:-/tmp}/scribe-gui-XXXXXX")
trap 'rm -rf "$TMP"' EXIT INT TERM
XDG_CONFIG_HOME="$TMP/config"
XDG_DATA_HOME="$TMP/data"
XDG_STATE_HOME="$TMP/state"
XDG_CACHE_HOME="$TMP/cache"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME"
export XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME
export GSETTINGS_BACKEND=memory
# La aplicación aborta al leer una clave que el esquema instalado no tiene, y
# el esquema de este árbol no tiene por qué estar instalado.
ESQUEMAS="$TMP/schemas"
mkdir -p "$ESQUEMAS"
cp data/io.github.gnacho.Scribe.gschema.xml data/io.github.gnacho.ScribeVault.gschema.xml "$ESQUEMAS/"
glib-compile-schemas "$ESQUEMAS"
export GSETTINGS_SCHEMA_DIR="$ESQUEMAS"
# Sin esto, el bus de accesibilidad y el portal se buscan por D-Bus y cada
# test paga el tiempo de espera de algo que no va a aparecer.
export GTK_A11Y=none NO_AT_BRIDGE=1 GIO_USE_PORTALS=0 GDK_BACKEND=x11

# Aquí sí se quiere el gvfs de verdad: tests/gvfs.rs monta `localtest://` y el
# de la imagen remota lee por URI. `cargo test` lleva lo contrario, porque allí
# el cliente de gvfs entraba desde varios hilos a la vez y se llevaba el
# proceso por delante (.cargo/config.toml, #290); aquí cada test tiene su
# proceso, así que no hay con quién competir. Se pone explícito para que no
# dependa de si este guion se lanza desde cargo o a pelo.
export GIO_USE_VFS=gvfs

# ---- fuentes deterministas -------------------------------------------------
# El editor pide familias genéricas (sans, serif, mono) y quien las resuelve es
# fontconfig, así que la fuente real cambia de una máquina a otra: aquí
# «sans-serif» es Noto Sans y en el runner de Ubuntu es DejaVu Sans. Con otra
# métrica cambia la altura de línea y el ajuste de línea, y los tests que
# comprueban en qué línea se ha quedado la vista fallan por dos o tres líneas
# sin que nada esté roto (#301). DejaVu está prácticamente en todas partes, así
# que se fija ella y la geometría deja de depender del sistema.
if fc-list 2>/dev/null | grep -qi dejavu; then
    cat > "$TMP/fonts.conf" <<XML
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig>
  <dir>/usr/share/fonts</dir>
  <dir>/usr/local/share/fonts</dir>
  <cachedir>$TMP/fontcache</cachedir>
  <match target="pattern">
    <test name="family"><string>sans-serif</string></test>
    <edit name="family" mode="prepend" binding="strong"><string>DejaVu Sans</string></edit>
  </match>
  <match target="pattern">
    <test name="family"><string>serif</string></test>
    <edit name="family" mode="prepend" binding="strong"><string>DejaVu Serif</string></edit>
  </match>
  <match target="pattern">
    <test name="family"><string>monospace</string></test>
    <edit name="family" mode="prepend" binding="strong"><string>DejaVu Sans Mono</string></edit>
  </match>
</fontconfig>
XML
    mkdir -p "$TMP/fontcache"
    export FONTCONFIG_FILE="$TMP/fonts.conf"
    echo "-- fuentes: DejaVu fijada para sans, serif y mono"
else
    echo "-- fuentes: sin DejaVu; los tests de geometría pueden fallar por la métrica"
fi

# ---- montaje de pruebas de gvfs --------------------------------------------
# tests/gvfs.rs necesita un montaje de verdad y hasta ahora pedía montarlo a
# mano, así que en la práctica no lo ejecutaba nadie. `localtest://` es el
# backend de pruebas que trae gvfs: sirve ficheros locales por D-Bus, con el
# mismo recorrido que smb:// o sftp:// y sin servidor ninguno. Dentro de la
# sesión de D-Bus de esta tanda, montarlo es una orden.
if gio mount localtest:/// >/dev/null 2>&1; then
    echo "-- gvfs: localtest:/// montado"
    desmontar() { gio mount -u localtest:/// >/dev/null 2>&1 || true; rm -rf "$TMP"; }
    trap 'desmontar' EXIT INT TERM
else
    echo "-- gvfs: no se pudo montar localtest:/// (¿falta el paquete gvfs?); sus tests fallarán"
fi

# ---- qué ejecutar ----------------------------------------------------------
# Las rutas de los binarios se las da cargo; así no hay que adivinar el hash
# del nombre ni dónde está el directorio de destino.
LISTA="$TMP/binarios"
$CARGO test --no-run --message-format=json 2>/dev/null | python3 -c '
import sys, json
for linea in sys.stdin:
    try:
        m = json.loads(linea)
    except ValueError:
        continue
    if m.get("reason") != "compiler-artifact":
        continue
    if m.get("executable") and m.get("profile", {}).get("test"):
        print(m["target"]["name"], m["executable"])
' | sort > "$LISTA"

[ -s "$LISTA" ] || { echo "no hay binarios de test: ¿compiló cargo?" >&2; exit 1; }

pasados=0
fallados=0
saltados=0
FALLOS="$TMP/fallos"
: > "$FALLOS"

while read -r nombre exe; do
    case " $LENTOS " in
        *" $nombre "*)
            echo "  -- $nombre: lento, fuera (INCLUIR_LENTOS=1 lo incluye)"
            continue
            ;;
    esac
    if [ -n "$FILTRO" ]; then
        case "$nombre" in
            *"$FILTRO"*) ;;
            *) continue ;;
        esac
    fi
    # Nombres de los tests ignorados de ESTE binario.
    tests=$("$exe" --list --ignored 2>/dev/null | sed -n 's/: test$//p')
    [ -n "$tests" ] || continue
    # Un test que se cuelga no puede parar la tanda entera, pero el límite no
    # puede ser el mismo para todos: `crash_stress` abre un documento enorme y
    # tarda unos once minutos él solo.
    limite=300
    case " $TODOS_LENTOS " in
        *" $nombre "*) limite=1800 ;;
    esac
    echo "== $nombre"
    for t in $tests; do
        # --nocapture porque un test que se salta lo dice por su salida, y
        # libtest se la traga cuando pasa. Va todo al fichero temporal, así
        # que no ensucia la tanda.
        if timeout "$limite" "$exe" --ignored --exact "$t" --test-threads=1 \
            --nocapture > "$TMP/salida" 2>&1; then
            # Un test puede pasar porque no había nada que comprobar en esta
            # máquina (un GTK sin el arreglo que el test vigila, por ejemplo).
            # Eso no es un aprobado: se cuenta aparte y se dice el motivo, que
            # si no la tanda sale verde callándose lo que no miró.
            motivo=$(grep -am1 "^SALTADO:" "$TMP/salida" | sed 's/^SALTADO: //')
            if [ -n "$motivo" ]; then
                saltados=$((saltados + 1))
                echo "   salta $t: $motivo"
            else
                pasados=$((pasados + 1))
                echo "   ok   $t"
            fi
        else
            codigo=$?
            fallados=$((fallados + 1))
            echo "   FALLA $t (salida $codigo)"
            {
                echo "### $nombre :: $t (salida $codigo)"
                tail -30 "$TMP/salida"
                echo
            } >> "$FALLOS"
        fi
    done
done < "$LISTA"

echo
echo "tests con display: $pasados pasados, $fallados fallados, $saltados saltados"
if [ "$fallados" -gt 0 ]; then
    echo
    cat "$FALLOS"
    exit 1
fi
# Un salto es legítimo donde el toolkit no trae el arreglo que el test vigila,
# y es un agujero donde sí lo trae. Con SIN_SALTOS=1 la tanda exige que no se
# salte nada: lo usa el job de CI que corre sobre un GTK actual, porque un job
# cuyos tests se saltan comprueba lo mismo que no tenerlo (#310).
if [ "${SIN_SALTOS:-0}" = "1" ] && [ "$saltados" -gt 0 ]; then
    echo
    echo "SIN_SALTOS=1 y $saltados saltados: en esta máquina tenían que correr." >&2
    exit 1
fi
