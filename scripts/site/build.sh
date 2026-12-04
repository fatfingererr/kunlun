#!/usr/bin/env bash
# Build the documentation site: sync the repository documents, list the media of a docs checkout, run zola, index
# the pages for search, and optionally mirror the result into a docs checkout.
#
#   scripts/site/build.sh [--docs-dir DIR] [--strict-media] [--output-dir DIR] [--base-url URL]
#                         [--no-search] [--copy-assets] [--deploy]
#
#   --docs-dir DIR     checkout of the docs branch (the folder that holds assets/); without it every figure is a
#                      placeholder
#   --strict-media     fail when a P0 asset of site/media-catalog.toml is missing from the checkout
#   --output-dir DIR   where zola writes the site (default: site/public)
#   --base-url URL     build for another address, for example http://127.0.0.1:1111 (default: the one of config.toml)
#   --no-search        do not run pagefind
#   --copy-assets      copy the checkout's assets/ into the output, for a complete local preview
#   --deploy           mirror the output into --docs-dir without touching assets/, .git, .nojekyll, README.md and
#                      CNAME; nothing is committed
#
# Tools: python3, zola (or $ZOLA), and pagefind_extended or pagefind (or $PAGEFIND; the extended build segments
# Chinese text).
set -euo pipefail

docs_dir=""; strict=0; output=""; base_url=""; search=1; copy_assets=0; deploy=0
while [ $# -gt 0 ]; do
  case "$1" in
    --docs-dir) docs_dir="$2"; shift 2 ;;
    --strict-media) strict=1; shift ;;
    --output-dir) output="$2"; shift 2 ;;
    --base-url) base_url="$2"; shift 2 ;;
    --no-search) search=0; shift ;;
    --copy-assets) copy_assets=1; shift ;;
    --deploy) deploy=1; shift ;;
    -h|--help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

fail() { echo "error: $*" >&2; exit 1; }
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
[ -n "$output" ] || output="$root/site/public"
python_cmd=""
for c in python3 python; do command -v "$c" >/dev/null 2>&1 && "$c" -c "import tomllib" >/dev/null 2>&1 && { python_cmd="$c"; break; }; done
[ -n "$python_cmd" ] || fail "Python 3.11 or newer is required"
zola="${ZOLA:-zola}"; command -v "$zola" >/dev/null 2>&1 || fail "zola is not installed (set ZOLA to its path)"
[ "$deploy" -eq 0 ] || [ -n "$docs_dir" ] || fail "--deploy needs --docs-dir"

echo "== sync documents"
"$python_cmd" "$root/scripts/site/sync_docs.py"
echo "== media manifest"
manifest_args=()
[ -z "$docs_dir" ] || manifest_args+=("$docs_dir")
[ "$strict" -eq 0 ] || manifest_args+=(--strict-media)
"$python_cmd" "$root/scripts/site/media_manifest.py" "${manifest_args[@]}"
echo "== zola build"
zola_args=(--root "$root/site" build --output-dir "$output" --force)
[ -z "$base_url" ] || zola_args+=(--base-url "$base_url")
"$zola" "${zola_args[@]}"

if [ "$search" -eq 1 ]; then
  pagefind="${PAGEFIND:-}"
  if [ -z "$pagefind" ]; then
    for c in pagefind_extended pagefind; do command -v "$c" >/dev/null 2>&1 && { pagefind="$c"; break; }; done
  fi
  if [ -n "$pagefind" ]; then
    echo "== search index ($pagefind)"
    "$pagefind" --site "$output"
  else
    echo "notice: pagefind is not installed; the site has no search index and its search box stays hidden"
  fi
fi

if [ "$copy_assets" -eq 1 ] && [ -d "${docs_dir:-/nonexistent}/assets" ]; then
  echo "== copy assets for a local preview"
  mkdir -p "$output/assets" && cp -R "$docs_dir/assets/." "$output/assets/"
fi

if [ "$deploy" -eq 1 ]; then
  [ -s "$output/index.html" ] || fail "the output has no index.html; refusing to deploy an empty site"
  command -v rsync >/dev/null 2>&1 || fail "rsync is required for --deploy"
  echo "== mirror into $docs_dir"
  rsync -a --delete --exclude=/assets/ --exclude=/.git/ --exclude=/.nojekyll --exclude=/README.md --exclude=/CNAME "$output/" "$docs_dir/"
  echo "mirrored; review and commit it in $docs_dir"
fi
echo "done: $output"
