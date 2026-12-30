#!/bin/sh
# Adds Globe to your apps, for this account only. Run the one from a newer archive to update.
# To undo it, delete the three files that it names.
set -eu
cd "$(dirname "$0")"
id=app.globe-ade.globe
case ${XDG_DATA_HOME:-} in
    /*) data=$XDG_DATA_HOME ;;
    *) data=$HOME/.local/share ;;
esac
program=$HOME/.local/bin/globe-ade
launcher=$data/applications/$id.desktop
icon=$data/icons/hicolor/256x256/apps/$id.png
mkdir -p "$(dirname "$program")" "$(dirname "$launcher")" "$(dirname "$icon")"
# A running instance keeps its copy of the executable until it quits.
install -m 755 globe "$program.new"
mv -f "$program.new" "$program"
cp "$id.png" "$icon"
# The desktop unescapes the entry before parsing Exec's quotes and field codes.
command_path=$(printf '%s\n' "$program" | sed 's/[\\"$`]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
{
    cat "$id.desktop"
    # GIO checks the executable before expanding %% in its arguments.
    printf 'Exec=/usr/bin/env "%s"\n' "$command_path"
} > "$launcher"
printf 'Globe ADE is in your apps now. It added these files:\n%s\n%s\n%s\n' "$program" "$launcher" "$icon"
