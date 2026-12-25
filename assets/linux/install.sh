#!/bin/sh
# Adds Globe to your apps, for this account only. Run the one from a newer archive to update.
# To undo it, delete the three files that it names.
set -eu
cd "$(dirname "$0")"
id=app.globe-ade.globe
data=${XDG_DATA_HOME:-$HOME/.local/share}
program=$HOME/.local/bin/globe-ade
launcher=$data/applications/$id.desktop
icon=$data/icons/hicolor/256x256/apps/$id.png
mkdir -p "$(dirname "$program")" "$(dirname "$launcher")" "$(dirname "$icon")"
# A Globe that is open keeps its own copy of the file until it quits.
cp globe "$program.new"
mv -f "$program.new" "$program"
cp "$id.png" "$icon"
# A desktop doesn't look for programs in ~/.local/bin, so the launcher names the whole path.
{
    cat "$id.desktop"
    printf 'Exec="%s"\n' "$program"
} > "$launcher"
printf 'Globe ADE is in your apps now. It added these files:\n%s\n%s\n%s\n' "$program" "$launcher" "$icon"
