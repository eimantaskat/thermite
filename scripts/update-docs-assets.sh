#!/usr/bin/env bash
# Copies the Swagger UI and ReDoc files the docs pages serve from their npm packages into
# crates/thermite-core/vendor, after checking each package against its pinned integrity.
#
#   scripts/update-docs-assets.sh                 replace the vendored files
#   scripts/update-docs-assets.sh --check         fail when a vendored file differs from its package
#   scripts/update-docs-assets.sh --style-hashes  print the CSP hashes of the <style> elements ReDoc adds
#
# To move to a new release, change its version and integrity below (from
# https://registry.npmjs.org/<package>/<version>, `dist.integrity`), run the script and test both pages.
#
# The ReDoc hash is computed with Python 3: the command in PYTHON= when set, else the first of
# python3, python and py that runs, so it also works on Windows.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
vendor="$root/crates/thermite-core/vendor"

# name, version, integrity, vendor directory, then the files taken from the package
packages=(
    "swagger-ui-dist|5.35.1|sha512-XPBzLiPyIvwg2KYyNZIxOVS77pD0SNMbiSIwvpPXbU5bC/F4zvXxGraK3Hpyxug1b89fH5T29gSsW6rBxMmPyg==|swagger-ui|LICENSE NOTICE swagger-ui-bundle.js swagger-ui-bundle.js.LICENSE.txt swagger-ui.css oauth2-redirect.js"
    "redoc|2.5.4|sha512-M6jWhG1qoBnH6TFmzJnstyCZ87HmOY/UzDm78mHiYihEdlV/YcS9ogOo1NlElnJMeLsyxHFe2yFc4sNjHTrABQ==|redoc|LICENSE bundles/redoc.standalone.js bundles/redoc.standalone.js.LICENSE.txt"
)

python_command() {
    if [[ -n ${PYTHON:-} ]]; then
        echo "$PYTHON"
        return
    fi
    local candidate
    for candidate in python3 python py; do
        # on Windows, python3 and python may be store shortcuts that only print a hint
        if "$candidate" -c 'import sys; sys.exit(sys.version_info < (3,))' >/dev/null 2>&1; then
            echo "$candidate"
            return
        fi
    done
    echo "no Python 3 found as python3, python or py; install it, or set PYTHON= to its command" >&2
    return 1
}

style_hashes() {
    local python
    python=$(python_command)
    # the styled-components elements start empty, and the scrollbar CSS is fixed by the bundle
    printf "'sha256-%s'\n" "$(printf '' | openssl dgst -sha256 -binary | base64)"
    "$python" -I "$root/scripts/redoc-style-hash.py" "$vendor/redoc/redoc.standalone.js"
}

mode=${1:-update}
case $mode in
    update | --check) ;;
    --style-hashes)
        style_hashes
        exit 0
        ;;
    *)
        echo "usage: $0 [--check | --style-hashes]" >&2
        exit 2
        ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
status=0

for package in "${packages[@]}"; do
    IFS='|' read -r name version integrity directory files <<<"$package"
    tarball="$work/$name-$version.tgz"
    curl --fail --silent --show-error --location --output "$tarball" \
        "https://registry.npmjs.org/$name/-/$name-$version.tgz"
    actual="sha512-$(openssl dgst -sha512 -binary "$tarball" | base64 | tr -d '\n')"
    if [[ $actual != "$integrity" ]]; then
        echo "$name $version: the tarball's integrity is $actual, not the pinned $integrity" >&2
        exit 1
    fi
    mkdir -p "$work/$name"
    tar -xzf "$tarball" -C "$work/$name"
    for file in $files; do
        source="$work/$name/package/$file"
        target="$vendor/$directory/$(basename "$file")"
        if [[ $mode == --check ]]; then
            if ! cmp -s "$source" "$target"; then
                echo "$target differs from $file in $name $version" >&2
                status=1
            fi
        else
            mkdir -p "$vendor/$directory"
            cp "$source" "$target"
        fi
    done
    if [[ $mode == --check ]]; then
        expected=$(tr ' ' '\n' <<<"$files" | xargs -n1 basename | sort)
        present=$(ls "$vendor/$directory" | sort)
        if [[ $expected != "$present" ]]; then
            echo "$vendor/$directory holds files the script does not take from $name $version" >&2
            status=1
        fi
    fi
done

# the hashes ReDoc's policy allows, against those its vendored bundle needs
policy="$root/crates/thermite-core/src/openapi/csp.rs"
allowed=$(grep -o "'sha256-[^']*'" "$policy" | sort -u)
needed=$(style_hashes | sort -u)
if [[ $allowed != "$needed" ]]; then
    echo "the style hashes in $policy are not those the vendored ReDoc needs:" >&2
    echo "$needed" >&2
    status=1
fi

if [[ $mode == update ]]; then
    echo "updated"
fi
exit $status
