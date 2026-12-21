#!/bin/sh
# Regenerate the embedded Dock artwork with librsvg (brew install librsvg).
set -eu
cd "$(dirname "$0")/../assets"
mkdir -p icons
render() {
    sed "s/#52c59f/$2/g; s/#006749/$3/g; s/#101819/$4/g" icon.svg |
        rsvg-convert -w 1024 -h 1024 > "icons/$1.png"
}
render deep-jade '#52c59f' '#006749' '#101819'
render jade '#96e1c6' '#178871' '#101c20'
render sage '#c3d3c6' '#658f84' '#1d2426'
render spruce '#69c7b0' '#136357' '#10191d'
render glacier '#b4e1ef' '#457fb9' '#111c2a'
render periwinkle '#ccc9ff' '#7874cd' '#191929'
render silver '#ebebed' '#838b96' '#17181a'
render sea-glass '#cef5e7' '#629e94' '#142326'
render celadon '#b5daca' '#518779' '#192423'
render malachite '#83e4b9' '#008656' '#0d1c19'
render lagoon '#83dedb' '#117e89' '#0b1e26'
render black-jade '#a1f4da' '#168d78' '#0b0e12'
