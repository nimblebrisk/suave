#!/usr/bin/env bash
# Sign the public release checksums and the pacman repository artifacts.
# The private key is supplied by the maintainer's local GPG keyring; never store it here.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ -z "${SUAVE_SIGNING_KEY:-}" ]]; then
    echo "Set SUAVE_SIGNING_KEY to the maintainer's GPG key ID or fingerprint." >&2
    exit 2
fi

for file in dist/SHA256SUMS dist/suave.db dist/suave-*.pkg.tar.zst; do
    [[ -f "$file" ]] || continue
    gpg --batch --yes --local-user "$SUAVE_SIGNING_KEY" --detach-sign --output "$file.sig" "$file"
done

echo "Signed release artifacts with $SUAVE_SIGNING_KEY."
echo "Publish the matching public key and fingerprint through an authenticated channel."
