#!/usr/bin/env bash
# Local release for OpenTerm. Builds the app, signs it with your Developer ID, notarizes and
# staples it, signs the updater archive, writes latest.json (the updater manifest) and
# publishes everything as a GitHub release. Run by hand, from a clean git tree:
#
#   scripts/release.sh                      # release the version already in package.json
#   scripts/release.sh 0.2.0                # bump to 0.2.0 first (commits the bump)
#   scripts/release.sh 0.2.0 "What's new"   # with release notes (default: src/changelog.json)
#
# One-time setup (see README → Releasing):
#   ~/.tauri/openterm.key         updater signing key  (npx tauri signer generate -w ~/.tauri/openterm.key)
#   ~/.tauri/openterm-notary.env  App Store Connect API key for notarization:
#                                   APPLE_API_ISSUER=<issuer id>
#                                   APPLE_API_KEY=<key id>
#                                   APPLE_API_KEY_PATH=$HOME/.appstoreconnect/private_keys/AuthKey_<key id>.p8
#   A "Developer ID Application" certificate in your login keychain.
set -euo pipefail

REPO="kczepiec/openterm"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KEY_FILE="${TAURI_SIGNING_PRIVATE_KEY_FILE:-$HOME/.tauri/openterm.key}"
NOTARY_ENV="${OPENTERM_NOTARY_ENV:-$HOME/.tauri/openterm-notary.env}"
cd "$ROOT"

die() { echo "✗ $*" >&2; exit 1; }
step() { echo "→ $*"; }

# ---- preflight ----
[[ -f "$KEY_FILE" ]] || die "Updater signing key not found: $KEY_FILE"
[[ -f "$NOTARY_ENV" ]] || die "Notarization credentials not found: $NOTARY_ENV (see README → Releasing)"
gh auth status >/dev/null 2>&1 || die "gh is not logged in (run: gh auth login)"
[[ -z "$(git status --porcelain)" ]] || die "Working tree is not clean — commit first"

set -a; source "$NOTARY_ENV"; set +a
[[ -n "${APPLE_API_ISSUER:-}" && -n "${APPLE_API_KEY:-}" && -n "${APPLE_API_KEY_PATH:-}" ]] \
  || die "APPLE_API_ISSUER, APPLE_API_KEY and APPLE_API_KEY_PATH must be set in $NOTARY_ENV"
[[ -f "$APPLE_API_KEY_PATH" ]] || die "APPLE_API_KEY_PATH does not exist: $APPLE_API_KEY_PATH"

if [[ -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  APPLE_SIGNING_IDENTITY="$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)"
fi
[[ -n "$APPLE_SIGNING_IDENTITY" ]] || die "No 'Developer ID Application' certificate in the keychain"
export APPLE_SIGNING_IDENTITY

# The DMG bundler drives Finder on a volume named "OpenTerm"; a mounted OpenTerm disk image
# (e.g. an installer left open from Downloads) makes that step fail.
[[ ! -d /Volumes/OpenTerm ]] || die "Eject the mounted OpenTerm disk image first: hdiutil detach /Volumes/OpenTerm"

# ---- version ----
if [[ $# -ge 1 && -n "$1" ]]; then
  NEW="$1"
  [[ "$NEW" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "Version must look like X.Y.Z, e.g. 0.2.0"
  [[ -n "${2:-}" ]] || grep -q "\"version\": \"$NEW\"" src/changelog.json \
    || die "Add $NEW to src/changelog.json (shown in the app after updating) or pass notes as the 2nd argument"
  node -e '
    const fs = require("fs"), v = process.argv[1];
    for (const f of ["package.json", "src-tauri/tauri.conf.json"]) {
      const j = JSON.parse(fs.readFileSync(f, "utf8")); j.version = v;
      fs.writeFileSync(f, JSON.stringify(j, null, 2) + "\n");
    }' "$NEW"
  sed -i '' -E "1,/^version = /s/^version = \".*\"/version = \"$NEW\"/" src-tauri/Cargo.toml
  (cd src-tauri && cargo update -p openterm --offline >/dev/null 2>&1 || cargo generate-lockfile >/dev/null)
  npm install --package-lock-only --ignore-scripts >/dev/null
  git add package.json package-lock.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock
  git commit -m "Release v$NEW"
fi
VERSION="$(node -p 'require("./package.json").version')"
TAG="v$VERSION"
# Release notes: the argument, else this version's English changes from src/changelog.json, grouped by type
NOTES="${2:-$(node -e '
  const e = require("./src/changelog.json").find((x) => x.version === process.argv[1]);
  const head = { added: "New", improved: "Improved", fixed: "Fixed", changed: "Changed" };
  process.stdout.write(!e ? "" : Object.keys(head)
    .map((t) => [t, e.changes.filter((c) => c.type === t)]).filter(([, cs]) => cs.length)
    .map(([t, cs]) => "### " + head[t] + "\n" + cs.map((c) => "- " + c.en).join("\n")).join("\n\n"));
' "$VERSION")}"
[[ -n "$NOTES" ]] || die "No notes: pass them as the 2nd argument or add $VERSION to src/changelog.json"
gh release view "$TAG" -R "$REPO" >/dev/null 2>&1 && die "Release $TAG already exists"

case "$(uname -m)" in
  arm64) ARCH=aarch64 ;;
  x86_64) ARCH=x86_64 ;;
  *) die "Unsupported architecture: $(uname -m)" ;;
esac

# ---- build, sign, notarize ----
step "Building OpenTerm $VERSION ($ARCH), signed as: $APPLE_SIGNING_IDENTITY"
export TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY_FILE")"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
npm run tauri build -- --bundles app,dmg

BUNDLE="src-tauri/target/release/bundle"
step "Verifying signature and notarization"
codesign --verify --deep --strict "$BUNDLE/macos/OpenTerm.app"
xcrun stapler validate "$BUNDLE/macos/OpenTerm.app" >/dev/null || die "The app is not stapled — notarization failed"
spctl --assess --type execute "$BUNDLE/macos/OpenTerm.app" || die "Gatekeeper rejects the app"

DMG_SRC="$(ls "$BUNDLE/dmg/"OpenTerm_*"_${ARCH}.dmg")"
step "Notarizing the disk image"
xcrun notarytool submit "$DMG_SRC" --key "$APPLE_API_KEY_PATH" \
  --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER" --wait
xcrun stapler staple "$DMG_SRC"

# ---- assets ----
OUT="src-tauri/target/release-assets/$TAG"
rm -rf "$OUT" && mkdir -p "$OUT"
APP_TGZ="OpenTerm_${VERSION}_${ARCH}.app.tar.gz"
DMG="OpenTerm_${VERSION}_${ARCH}.dmg"
cp "$BUNDLE/macos/OpenTerm.app.tar.gz" "$OUT/$APP_TGZ"
cp "$BUNDLE/macos/OpenTerm.app.tar.gz.sig" "$OUT/$APP_TGZ.sig"
cp "$DMG_SRC" "$OUT/$DMG"

node -e '
  const fs = require("fs");
  const [out, version, notes, arch, tgz, repo, tag] = process.argv.slice(1);
  const manifest = {
    version, notes, pub_date: new Date().toISOString(),
    platforms: { [`darwin-${arch}`]: {
      signature: fs.readFileSync(`${out}/${tgz}.sig`, "utf8").trim(),
      url: `https://github.com/${repo}/releases/download/${tag}/${tgz}`,
    } },
  };
  fs.writeFileSync(`${out}/latest.json`, JSON.stringify(manifest, null, 2) + "\n");
' "$OUT" "$VERSION" "$NOTES" "$ARCH" "$APP_TGZ" "$REPO" "$TAG"

# ---- publish ----
step "Publishing $TAG to github.com/$REPO"
git tag -a "$TAG" -m "OpenTerm $VERSION" 2>/dev/null || true
git push origin HEAD "$TAG"
gh release create "$TAG" -R "$REPO" --title "OpenTerm $VERSION" --notes "$NOTES" \
  "$OUT/$DMG" "$OUT/$APP_TGZ" "$OUT/$APP_TGZ.sig" "$OUT/latest.json"

# Tell running copies to check now (they also poll every 5 minutes). Best effort: a failure here
# never fails the release. Topic must match RELEASE_FEED in src/components/UpdateIsland.tsx.
curl -fsS -m 10 -H "Title: OpenTerm $VERSION" -d "OpenTerm $VERSION is out" https://ntfy.sh/openterm-releases >/dev/null \
  && echo "→ Notified running apps" || echo "! Could not notify running apps; they will find the update on their next check"

# Forget the build copy and the DMG mounts the bundler used: extra registrations of the same
# bundle id make the Dock show a second OpenTerm icon next to the pinned one.
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Versions/A/Frameworks/LaunchServices.framework/Versions/A/Support/lsregister
"$LSREGISTER" -u "$BUNDLE/macos/OpenTerm.app" 2>/dev/null || true
"$LSREGISTER" -dump 2>/dev/null | sed -n 's|^path: *\(/Volumes/dmg\.[^ ]*/OpenTerm\.app\) .*|\1|p' | sort -u \
  | while read -r p; do "$LSREGISTER" -u "$p" 2>/dev/null || true; done

echo "✓ Done: https://github.com/$REPO/releases/tag/$TAG"
echo "  Manifest: https://github.com/$REPO/releases/latest/download/latest.json"
