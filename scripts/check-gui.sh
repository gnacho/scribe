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
LENTOS="crash_stress perf"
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
cp data/io.github.gnacho.Scribe.gschema.xml "$ESQUEMAS/"
glib-compile-schemas "$ESQUEMAS"
export GSETTINGS_SCHEMA_DIR="$ESQUEMAS"
# Sin esto, el bus de accesibilidad y el portal se buscan por D-Bus y cada
# test paga el tiempo de espera de algo que no va a aparecer.
export GTK_A11Y=none NO_AT_BRIDGE=1 GIO_USE_PORTALS=0 GDK_BACKEND=x11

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
    echo "== $nombre"
    for t in $tests; do
        # Un test que se cuelga no puede parar la tanda entera: el tiempo es
        # generoso porque algunos abren ventanas y esperan al bucle.
        if timeout 300 "$exe" --ignored --exact "$t" --test-threads=1 \
            > "$TMP/salida" 2>&1; then
            pasados=$((pasados + 1))
            echo "   ok   $t"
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
