# axross-android-buddy: puts a CA into the system store until the next
# restart. $1: the CA file (named <subject hash>.0), $2: the work folder.
# The work folder is the script's once it holds "$2/lock" (an atomic mkdir):
# the program takes the same lock before it removes anything, so a script
# that starts late finds it taken and goes without a change (chaos BUG-04).
# Every BUDDY-CA-* line also goes to "$2.result" (readable by the shell),
# so the program can read the outcome after a lost connection.
# The store changes in one step - a bind mount of a complete, checked copy
# - or not at all. Each outcome is one BUDDY-CA-* line; nothing is claimed
# that was not read back. No `set -e`: every step is checked by hand.
CA="$1"; T="$2"; R="$2.result"
# the lock first: taken by the program, the work folder is no longer ours
# (nothing touched, nothing removed - the program tidies it)
mkdir "$T/lock" 2>/dev/null || { echo "BUDDY-CA-UNCHANGED the program took the work folder back"; exit 1; }
: > "$R" && chmod 644 "$R"
D=/system/etc/security/cacerts
A=/apex/com.android.conscrypt/cacerts
S="$T/stage"
export LC_ALL=C
# The program may quit or lose the phone mid-way: carry on to the end (or
# to a checked undo) instead of dying half-done.
trap '' HUP PIPE
STATE=before; STAGED=; UNDO=; ZYG=; SRC=; NEW=
say() { echo "$*" 2>/dev/null; echo "$*" >> "$R" 2>/dev/null; }
# The SELinux label of a file or folder (fails when there is none).
label() {
  l=$(ls -Zd -- "$1" 2>/dev/null) || return 1
  l=${l%% *}
  [ -n "$l" ] && [ "$l" != "?" ] && echo "$l"
}
# "<name> <crc> <size>" for each file of $1, sorted, into $2.
sums() {
  : > "$2.u" || return 1
  for f in "$1"/*; do
    [ -f "$f" ] || continue
    c=$(cksum < "$f") || return 1
    echo "${f##*/} $c" >> "$2.u" || return 1
  done
  sort "$2.u" > "$2" && rm -f "$2.u"
}
# Every file of $1 labelled $FL, the folder itself $DL.
labels_ok() {
  l=$(label "$1") && [ "$l" = "$DL" ] || { WHY="${1} is labelled ${l:-?}, not $DL"; return 1; }
  for f in "$1"/*; do
    [ -f "$f" ] || continue
    l=$(label "$f") && [ "$l" = "$FL" ] || { WHY="${f##*/} is labelled ${l:-?}, not $FL"; return 1; }
  done
}
# The store as it reads now, against what it should be ($2).
reads_as() { sums "$1" "$T/now.sum" && cmp -s "$T/now.sum" "$2"; }
# Whether the new CA is out of sight at $2 in the namespace $1 ("self", or
# a pid). The new CA's name was free in the original store, so seeing it
# means one of our mounts is there - whatever the bookkeeping says (a
# signal can come between a mount and its note).
gone() {
  if [ "$1" = self ]; then
    if [ "$2" = "$D" ] && [ -n "$PRE_D" ]; then
      # (the legacy store had that name already: its own contents tell)
      reads_as "$D" "$T/d-before.sum"
    else
      [ ! -e "$2/$NEW" ]
    fi
  else
    ! nsenter --mount="/proc/$1/ns/mnt" -- ls "$2/$NEW" >/dev/null 2>&1
  fi
}
unmount() {
  if [ "$1" = self ]; then
    umount "$2" 2>/dev/null || umount -l "$2" 2>/dev/null
  else
    nsenter --mount="/proc/$1/ns/mnt" -- umount "$2" 2>/dev/null
  fi
}
rollback() {
  ok=1
  for m in $UNDO; do
    p=${m%%:*}; d=${m#*:}; i=0
    while ! gone "$p" "$d" && [ $i -lt 3 ]; do unmount "$p" "$d"; i=$((i + 1)); done
    gone "$p" "$d" || ok=0
  done
  UNDO=
  reads_as "$D" "$T/d-before.sum" || ok=0
  if [ "$SRC" = "$A" ]; then reads_as "$A" "$T/a-before.sum" || ok=0; fi
  if [ $ok = 1 ]; then say "BUDDY-CA-ROLLED-BACK $1"; else say "BUDDY-CA-UNKNOWN $1"; fi
}
fail() {
  trap '' INT TERM
  if [ "$STATE" = before ]; then say "BUDDY-CA-UNCHANGED $1"; else rollback "$1"; fi
  STATE=over
  exit 1
}
cleanup() {
  # never `rm -r`: while the staging tmpfs is mounted it IS the new store
  if [ -n "$STAGED" ]; then umount -l "$S" 2>/dev/null || umount "$S" 2>/dev/null; fi
  rmdir "$S" 2>/dev/null
  rm -f "$T"/*.sum "$T"/*.u "$T/overlay.sh" "$CA" 2>/dev/null
  rmdir "$T/lock" 2>/dev/null
  rmdir "$T" 2>/dev/null || say "BUDDY-CA-WARN the work folder $T stays"
  say BUDDY-CA-END
}
trap cleanup EXIT
trap 'fail "stopped by a signal"' INT TERM
say BUDDY-CA-START

[ "$(id -u 2>/dev/null)" = 0 ] || fail "the script does not run as root"
NAME=${CA##*/}; H=${NAME%%.*}
case "$H" in [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;; *) fail "not a store file name: $NAME";; esac
[ -s "$CA" ] || fail "the CA file is missing"
[ -d "$D" ] || fail "there is no store at $D"
if [ -d "$A" ] && [ -n "$(ls "$A" 2>/dev/null)" ]; then SRC="$A"; else SRC="$D"; fi
sums "$D" "$T/d-before.sum" || fail "cannot read $D"
SS="$T/d-before.sum"
if [ "$SRC" = "$A" ]; then
  sums "$A" "$T/a-before.sum" || fail "cannot read $A"
  SS="$T/a-before.sum"
fi
[ -s "$SS" ] || fail "the store $SRC is empty"

# the first free <hash>.<n>: never over another CA with the same hash
SAME=; n=0
while [ -e "$SRC/$H.$n" ]; do
  if cmp -s "$CA" "$SRC/$H.$n"; then STATE=over; say "BUDDY-CA-ALREADY $H.$n"; exit 0; fi
  SAME="$SAME $H.$n"; n=$((n + 1))
done
NEW="$H.$n"

REF=
for f in "$SRC"/*; do [ -f "$f" ] && { REF="$f"; break; }; done
FL=$(label "$REF") || fail "cannot read the SELinux label of $REF"
DL=$(label "$SRC") || fail "cannot read the SELinux label of $SRC"
C=$(cksum < "$CA") || fail "cannot read the CA file"
{ cat "$SS" && echo "$NEW $C"; } > "$T/want.u" && sort "$T/want.u" > "$T/want.sum" || fail "cannot write the work folder"
WANT=$(( $(wc -l < "$T/want.sum") ))

# 1. the complete new store, in a staging tmpfs
mkdir -p "$S" || fail "cannot make the staging folder"
mount -t tmpfs -o mode=755 buddy-ca "$S" || fail "cannot mount the staging tmpfs"
STAGED=1
cp "$SRC"/* "$S"/ || fail "cannot copy the store"
cp "$CA" "$S/$NEW" || fail "cannot copy the CA"
chmod 644 "$S"/* && chmod 755 "$S" || fail "chmod failed"
chcon "$FL" "$S"/* || fail "chcon $FL failed"
chcon "$DL" "$S" || fail "chcon $DL failed"
# 2. checked: the count, every file's checksum, every label
reads_as "$S" "$T/want.sum" || fail "the staged copy is not the store plus the new CA"
labels_ok "$S" || fail "staged: $WHY"

# where the new name was visible before the switch (review 2, N-L5: the
# legacy store may hold it, e.g. a module's copy of the same CA)
PRE_D=
[ -e "$D/$NEW" ] && PRE_D=1

# 3. only now the store itself
# (each place is noted before its mount: the undo looks at what is there)
STATE=switching
UNDO="self:$D"
mount --bind "$S" "$D" || fail "cannot mount over $D"
if [ "$SRC" = "$A" ]; then
  UNDO="self:$A $UNDO"
  mount --bind "$S" "$A" || fail "cannot mount over $A"
fi
for dir in "$D" $( [ "$SRC" = "$A" ] && echo "$A" ); do
  reads_as "$dir" "$T/want.sum" || fail "$dir does not read back as the new store"
  labels_ok "$dir" || fail "$dir: $WHY"
done
if [ "$SRC" = "$A" ]; then
  # Android 14+: zygote (and the webview zygote) get the store in their
  # mount namespace, so every app started from now on sees it
  ZYG=$(pidof zygote zygote64 webview_zygote 2>/dev/null)
  [ -n "$ZYG" ] || fail "no zygote found"
  for z in $ZYG; do
    UNDO="$z:$A $UNDO"
    nsenter --mount="/proc/$z/ns/mnt" -- mount --bind "$D" "$A" || fail "cannot mount the store for zygote $z"
    c=$(nsenter --mount="/proc/$z/ns/mnt" -- cat "$A/$NEW" | cksum)
    [ "$c" = "$C" ] || fail "zygote $z does not see the new CA"
  done
  # running apps, app zygotes and their children: best effort, counted
  ps -A -o PID,PPID > "$T/ps.u" 2>/dev/null
  P1=; P2=
  while read -r p pp; do
    case "$p$pp" in *[!0-9]*|'') continue;; esac
    case " $ZYG " in *" $pp "*) P1="$P1 $p";; esac
  done < "$T/ps.u"
  while read -r p pp; do
    case "$p$pp" in *[!0-9]*|'') continue;; esac
    case " $P1 " in *" $pp "*) P2="$P2 $p";; esac
  done < "$T/ps.u"
  SEEN=" $ZYG "; OK=0; MISS=0
  for p in $P1 $P2; do
    case "$SEEN" in *" $p "*) continue;; esac
    SEEN="$SEEN$p "
    UNDO="$p:$A $UNDO"
    # rebound only when read back there (review 2, N-L6)
    if nsenter --mount="/proc/$p/ns/mnt" -- mount --bind "$D" "$A" 2>/dev/null \
      && [ "$(nsenter --mount="/proc/$p/ns/mnt" -- cat "$A/$NEW" 2>/dev/null | cksum)" = "$C" ]; then
      OK=$((OK + 1))
    else
      MISS=$((MISS + 1))
    fi
  done
fi
# 4. done: from here on nothing is undone
trap '' INT TERM
STATE=done
[ -n "$SAME" ] && say "BUDDY-CA-SAME-HASH$SAME"
say "BUDDY-CA-ACTIVE $D $WANT"
if [ "$SRC" = "$A" ]; then
  say "BUDDY-CA-ACTIVE $A $WANT"
  for z in $ZYG; do say "BUDDY-CA-ZYGOTE $z"; done
  say "BUDDY-CA-APPS $OK $MISS"
fi
say "BUDDY-CA-NEW $NEW"
say "BUDDY-CA-DONE"
exit 0
