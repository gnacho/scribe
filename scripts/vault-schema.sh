#!/bin/sh
# Writes the GSettings schema of Scribe Vault from the one of Scribe.
#
# The two applications are the same program under two IDs, and each keeps its
# own preferences. GSettings cannot say "the same keys, somewhere else" for a
# schema that has a path (`extends` refuses it), so the second schema is a
# copy with the ID and the path changed. It is a generated file that is kept
# in the repository so that packagers install a file and run nothing; a unit
# test (`el_esquema_de_vault_es_el_de_scribe_con_otro_id`) fails when the two
# drift apart, and this is what puts them back together.
set -eu
RAIZ=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
sed -e 's|io\.github\.gnacho\.Scribe|io.github.gnacho.ScribeVault|g' \
    -e 's|/io/github/gnacho/Scribe/|/io/github/gnacho/ScribeVault/|g' \
    "$RAIZ/data/io.github.gnacho.Scribe.gschema.xml" \
    > "$RAIZ/data/io.github.gnacho.ScribeVault.gschema.xml"
