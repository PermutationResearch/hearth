#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Warfare requires macOS and a hardware Secure Enclave." >&2
  exit 1
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ "$#" -ne 1 && "$#" -ne 2 ]]; then
  echo "Usage: $0 INSTALL_DIRECTORY [SIGNING_IDENTITY]" >&2
  echo "Local use needs no Apple account, provisioning profile, or paid membership." >&2
  exit 2
fi
install_dir="$1"
signing_identity="${2:--}"
bundle_id="com.hearth.warfare"
swift build --package-path "$repo_root/native/warfare" --configuration release --product hearth-warfare
bin_dir="$(swift build --package-path "$repo_root/native/warfare" --configuration release --show-bin-path)"
mkdir -p "$install_dir"
bundle="$install_dir/HearthWarfare.app"
if [[ -e "$bundle" || -L "$install_dir/hearth-warfare" || -e "$install_dir/hearth-warfare" ]]; then
  echo "Installation already exists. Stop the agent and move the previous helper/bundle aside before upgrading." >&2
  exit 1
fi
mkdir -p "$bundle/Contents/MacOS"
install -m 755 "$bin_dir/hearth-warfare" "$bundle/Contents/MacOS/hearth-warfare"
/usr/libexec/PlistBuddy -c "Add :CFBundleIdentifier string $bundle_id" "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c 'Add :CFBundleExecutable string hearth-warfare' "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c 'Add :CFBundleName string Hearth Warfare' "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c 'Add :CFBundlePackageType string APPL' "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c 'Add :CFBundleVersion string 1' "$bundle/Contents/Info.plist"
if [[ "$signing_identity" == "-" ]]; then
  # Seal the complete bundle for local use. No restricted entitlements are used.
  codesign --force --sign - "$bundle"
else
  # Optional distribution identity; never a prerequisite for local enclave use.
  codesign --force --sign "$signing_identity" --options runtime --timestamp "$bundle"
fi
codesign --verify --strict "$bundle"
ln -s 'HearthWarfare.app/Contents/MacOS/hearth-warfare' "$install_dir/hearth-warfare"
echo "Installed $install_dir/hearth-warfare"
