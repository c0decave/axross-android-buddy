#!/bin/sh
# The whole test suite with a tripwire in place of every adb (review net-11
# R11-1): an `adb` and a `fastboot` first on PATH that record their call and
# fail, and ANDROID_HOME / ANDROID_SDK_ROOT pointing at an empty folder.
# A test that runs a real adb fails (and the tripwire's log says so); the
# test binaries also refuse it themselves (buddy_fastboot::run::check_spawn).
# Afterwards no adb server may listen on 5037 that was not there before,
# and no adb process of this run may remain.
#   scripts/test-guarded.sh [cargo test arguments]
set -u
# (not under the temporary folder: test binaries may run fakes from there)
base="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p "$base"
wire=$(mktemp -d "$base/tripwire.XXXXXX")
log="$wire/calls.log"
: > "$log"
mkdir -p "$wire/bin" "$wire/sdk"
for t in adb fastboot; do
    cat > "$wire/bin/$t" <<WIRE
#!/bin/sh
echo "$t \$*" >> "$log"
echo "tripwire: a test ran a real $t" >&2
exit 97
WIRE
    chmod +x "$wire/bin/$t"
done
listening() { ss -ltn 2>/dev/null | grep -c ':5037 ' || true; }
before=$(listening)
PATH="$wire/bin:$PATH" ANDROID_HOME="$wire/sdk" ANDROID_SDK_ROOT="$wire/sdk" \
    cargo test --workspace --locked --no-fail-fast "$@"
rc=$?
after=$(listening)
calls=$(wc -l < "$log")
echo "tripwire calls: $calls; listeners on 5037: $before before, $after after"
[ "$calls" -eq 0 ] || { cat "$log"; rc=1; }
[ "$after" -le "$before" ] || rc=1
rm -rf "$wire"
exit $rc
