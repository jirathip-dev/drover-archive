#!/bin/sh
# release-sign FILE (#1275): sign FILE with the Developer ID Application certificate (hardened runtime, secure
# timestamp, identifier drover), notarize it with the App Store Connect API key, and verify both. The release
# workflow's macOS job runs it with the five secrets in its environment (docs/releases.md); any failure exits non-zero
# and the job publishes nothing.
set -eu
f=${1:?usage: release-sign.sh FILE}
ftype=$(file -b "$f")
case "$ftype" in
  *"Mach-O"*) ;;
  *) echo "$f: expected a Mach-O binary, got: $ftype" >&2; exit 1 ;;
esac
case "$(basename "$f")" in
  *-aarch64-apple-darwin|*-arm64-apple-darwin) want_arch=arm64 ;;
  *-x86_64-apple-darwin) want_arch=x86_64 ;;
  *) want_arch="" ;;
esac
if [ -n "$want_arch" ] && command -v lipo >/dev/null 2>&1; then
  archs=$(lipo -archs "$f" 2>/dev/null || true)
  case " $archs " in
    *" $want_arch "*) ;;
    *) echo "$f: expected Mach-O arch $want_arch, got: ${archs:-unknown} ($ftype)" >&2; exit 1 ;;
  esac
fi
: "${MACOS_CERT_P12:?}" "${MACOS_CERT_PASSWORD:?}" "${ASC_API_KEY_P8:?}" "${ASC_API_KEY_ID:?}" "${ASC_API_ISSUER_ID:?}"
g2="$(dirname "$0")/certs/DeveloperIDG2CA.cer"
g2_sha=f16cd3c54c7f83cea4bf1a3e6a0819c8aaa8e4a1528fd144715f350643d2df3a
[ "$(shasum -a 256 "$g2" | cut -d' ' -f1)" = "$g2_sha" ] || { echo "$g2: sha256 is not the pinned one" >&2; exit 1; }
dir=$(mktemp -d)
kc="$dir/release.keychain-db"
trap 'security delete-keychain "$kc" 2>/dev/null || true; rm -rf "$dir"' EXIT
pw=$(openssl rand -hex 16)
security create-keychain -p "$pw" "$kc"
security set-keychain-settings -lut 3600 "$kc"
security unlock-keychain -p "$pw" "$kc"
security import "$g2" -k "$kc" -t cert >/dev/null
printf %s "$MACOS_CERT_P12" | base64 --decode > "$dir/cert.p12"
security import "$dir/cert.p12" -k "$kc" -P "$MACOS_CERT_PASSWORD" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$pw" "$kc" >/dev/null
# shellcheck disable=SC2046
security list-keychains -d user -s "$kc" $(security list-keychains -d user | tr -d '"')
printf %s "$ASC_API_KEY_P8" | base64 --decode > "$dir/key.p8"
codesign --force --options runtime --timestamp --identifier drover --keychain "$kc" \
  --sign "Developer ID Application" "$f"
ditto -c -k --keepParent "$f" "$dir/drover.zip"
out=$(xcrun notarytool submit "$dir/drover.zip" --key "$dir/key.p8" --key-id "$ASC_API_KEY_ID" \
  --issuer "$ASC_API_ISSUER_ID" --wait --output-format json || true)
echo "$out"
if ! echo "$out" | grep -q '"status" *: *"Accepted"'; then
  id=$(echo "$out" | sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p' | head -n 1)
  if [ -n "$id" ]; then
    xcrun notarytool log "$id" --key "$dir/key.p8" --key-id "$ASC_API_KEY_ID" \
      --issuer "$ASC_API_ISSUER_ID" >&2 || true
  fi
  echo "notarization not accepted" >&2
  exit 1
fi
codesign -dv --verbose=2 "$f" 2>&1 | tee "$dir/sig"
grep -q '^Authority=Developer ID Application' "$dir/sig" && grep -q '^Identifier=drover$' "$dir/sig"
codesign -v -R=notarized --check-notarization "$f"
spctl -a -vv -t install "$f"
