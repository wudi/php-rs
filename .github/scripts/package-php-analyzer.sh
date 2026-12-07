#!/usr/bin/env bash
set -euo pipefail

platform=$1
binary=$2
root=$(cd "$(dirname "$0")/../.." && pwd)
client="$root/tools/php-analyzer-vscode"
archive="php-analyzer-$platform.vsix"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

npm --prefix "$client" run vscode:prepublish
mkdir -p "$stage/extension/bin" "$stage/extension/dist" "$root/dist"
install -m 755 "$binary" "$stage/extension/bin/php-analyzer"
cp "$client/dist/extension.js" "$stage/extension/dist/"
cp "$root"/LICENSE{,-PHP,-PHP-BSD,-ZEND} "$root/THIRD-PARTY.md" "$stage/extension/"
cp "$root/crates/php-analyzer/third_party/phpstorm-stubs/LICENSE" "$stage/extension/LICENSE-phpstorm-stubs"

dependencies=$(npm --prefix "$client" ls --omit=dev --all --parseable)
shopt -s nocaseglob nullglob
while IFS= read -r dependency; do
  [[ "$dependency" != "$client" ]] || continue
  licenses=("$dependency"/license*)
  if ((${#licenses[@]})); then
    license_dir="$stage/extension/licenses/${dependency#"$client/node_modules/"}"
    mkdir -p "$license_dir"
    cp "${licenses[@]}" "$license_dir/"
  fi
done <<< "$dependencies"

node - "$client/package.json" > "$stage/extension/package.json" <<'JS'
const fs = require("node:fs");
const manifest = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
// The staged extension contains the built client and needs no npm dependencies.
delete manifest.scripts;
delete manifest.devDependencies;
delete manifest.dependencies;
delete manifest.overrides;
manifest.files = ["bin", "dist", "licenses", "LICENSE*", "THIRD-PARTY.md"];
process.stdout.write(JSON.stringify(manifest, null, 2));
JS

(
  cd "$stage/extension"
  "$client/node_modules/.bin/vsce" package --target "$platform" --no-dependencies --out "$root/dist/$archive"
)
unzip -q "$root/dist/$archive" -d "$stage/verified"
packaged="$stage/verified/extension/bin/php-analyzer"
cmp "$binary" "$packaged"
"$packaged" --version
(
  cd "$root/dist"
  shasum -a 256 "$archive" > "$archive.sha256"
)
