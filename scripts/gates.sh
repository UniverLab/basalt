#!/usr/bin/env bash
# Basamento's hard gates: lints, coverage, proofs, architecture and guards.
#
#   scripts/gates.sh                  every check; exits non-zero if any failed
#   scripts/gates.sh <check>          one check: lints | coverage | proofs | architecture | guards
#   scripts/gates.sh guards [base]    the guards against a base commit
#                                     (default: origin/main, else main)
#   scripts/gates.sh proofs-needed [base]
#                                     yes or no, with the reason; runs nothing else
#
# A missing tool fails its check and prints the install command with the pinned
# version. contributing/gates.md explains each check and the exception rules.
set -u

cd "$(dirname "$0")/.." || exit 70

# Pinned tool versions. CI installs the same ones (.github/workflows/gates.yml).
KANI_VERSION=0.68.0
AEL_VERSION=0.2.0
LLVM_COV_VERSION=0.8.7
COVERAGE_MIN=85

EXCEPTIONS=contributing/gate-exceptions.md
FAILED=()

say() { printf '%s\n' "$*"; }

# need <tool> <install command>: fails the calling check when the tool is absent.
need() {
  if command -v "$1" >/dev/null 2>&1; then
    return 0
  fi
  say "MISSING TOOL: $1. Install it with: $2"
  return 1
}

# --- lints ------------------------------------------------------------------

LINT_DENIES=(unwrap_used expect_used panic todo unimplemented unreachable
  indexing_slicing string_slice cast_possible_truncation cast_sign_loss cast_possible_wrap)

check_lints() {
  local name member missing=0 table=lints
  # A workspace (crates/) declares the lints once, and every member takes them.
  if [ -d crates ]; then table='workspace\.lints'; fi
  if ! grep -q "^\[${table}\.clippy\]" Cargo.toml || ! grep -q "^\[${table}\.rust\]" Cargo.toml; then
    say "Cargo.toml has no clippy and rust lint tables"
    return 1
  fi
  for member in crates/*/Cargo.toml; do
    [ -f "$member" ] || continue
    if ! awk '/^\[/ { t = $0 } t == "[lints]" && /^workspace = true/ { found = 1 } END { exit !found }' "$member"; then
      say "${member} does not take the workspace lints ([lints] workspace = true)"
      missing=1
    fi
  done
  for name in "${LINT_DENIES[@]}"; do
    if ! grep -qE "^${name} = \"deny\"" Cargo.toml; then
      say "Cargo.toml [lints.clippy] does not deny ${name}"
      missing=1
    fi
  done
  grep -qE '^unsafe_code = "deny"' Cargo.toml || { say 'Cargo.toml [lints.rust] does not deny unsafe_code'; missing=1; }
  [ "$missing" -eq 0 ] || return 1
  need cargo "install the Rust toolchain (rustup)" || return 1
  cargo clippy --locked --workspace --lib --bins -- -D warnings
  # The workspace build turns every feature on through the command line crate, so the engine
  # is also checked alone, as a program that links it gets it.
  if [ -d crates/basamento-core ]; then
    cargo clippy --locked -p basamento-core --lib -- -D warnings || return 1
  fi
}

# --- coverage ---------------------------------------------------------------

check_coverage() {
  need cargo-llvm-cov "cargo install cargo-llvm-cov --locked --version ${LLVM_COV_VERSION}" || return 1
  need python3 "install Python 3 from your package manager" || return 1
  local json rc
  json=$(mktemp)
  # The live store tests run only when a Postgres address is given (BASAMENTO_TEST_PG_URL).
  local features=()
  if [ -n "${BASAMENTO_TEST_PG_URL:-}" ]; then features=(--features live-stores); fi
  cargo llvm-cov --locked --workspace "${features[@]}" --no-report || { rm -f "$json"; return 1; }
  cargo llvm-cov report --json --output-path "$json" || { rm -f "$json"; return 1; }
  # Lines of src/ and crates/*/src/ only: the tests run the code, but their own lines are
  # not measured.
  python3 -I - "$json" "$PWD/" "$COVERAGE_MIN" <<'PY'
import json, re, sys
path, root, minimum = sys.argv[1], sys.argv[2], float(sys.argv[3])
files = json.load(open(path))["data"][0]["files"]
lines = [f["summary"]["lines"] for f in files if f["filename"].startswith(root)
         and re.match(r"(crates/[^/]+/)?src/", f["filename"][len(root):])]
count = sum(l["count"] for l in lines)
covered = sum(l["covered"] for l in lines)
percent = 100.0 * covered / count if count else 0.0
print(f"coverage of src/: {percent:.2f} % ({covered}/{count} lines), minimum {minimum:g} %")
sys.exit(0 if percent >= minimum else 1)
PY
  rc=$?
  rm -f "$json"
  return "$rc"
}

# --- proofs -----------------------------------------------------------------

# proofs_verdict <output file>: passes only when every harness verified and every
# harness reports a cover line with N == M > 0. A harness without that line fails.
proofs_verdict() {
  local out=$1 harnesses successes covers bad
  harnesses=$(grep -c '^Checking harness ' "$out")
  successes=$(grep -c 'VERIFICATION:- SUCCESSFUL' "$out")
  covers=$(grep -cE '[0-9]+ of [0-9]+ cover properties satisfied' "$out")
  bad=$(grep -oE '[0-9]+ of [0-9]+ cover properties satisfied' "$out" |
    awk '{ if ($1 != $3 || $1 + 0 == 0) bad++ } END { print bad + 0 }')
  say "proofs: ${harnesses} harnesses, ${successes} verified, ${covers} cover lines, ${bad} unsatisfied"
  [ "$harnesses" -gt 0 ] && [ "$successes" -eq "$harnesses" ] &&
    [ "$covers" -eq "$harnesses" ] && [ "$bad" -eq 0 ]
}

check_proofs() {
  need cargo-kani "cargo install --locked kani-verifier --version ${KANI_VERSION} && cargo kani setup" || return 1
  local out rc
  out=$(mktemp)
  local package=()
  if [ -d crates/basamento-core ]; then package=(-p basamento-core); fi
  cargo kani "${package[@]}" --lib >"$out" 2>&1
  rc=$?
  cat "$out"
  if [ "$rc" -ne 0 ]; then
    rm -f "$out"
    return 1
  fi
  proofs_verdict "$out"
  rc=$?
  rm -f "$out"
  return "$rc"
}

# changed_since <base>: every path the working tree changes against <base>. A rename reads
# as a delete and an add, and untracked files count.
changed_since() {
  { git diff --no-renames --name-only "$1"; git ls-files --others --exclude-standard; } | sort -u
}

# proof_file <path>: whether a change to <path> makes the proofs run. A proof that depends on
# another file adds that file here (contributing/gates.md).
proof_file() {
  case "$1" in
    src/plan.rs | src/chunk.rs | Cargo.toml | Cargo.lock | scripts/gates.sh | build.rs | rust-toolchain | rust-toolchain.toml) return 0 ;;
    src/plan/* | src/chunk/* | .cargo/*) return 0 ;;
    crates/*/src/plan.rs | crates/*/src/chunk.rs | crates/*/src/plan/* | crates/*/src/chunk/*) return 0 ;;
    crates/*/Cargo.toml | crates/*/build.rs) return 0 ;;
  esac
  return 1
}

# proofs_needed [base]: one line, "yes: <reason>" or "no: <reason>". The one decision about
# the proofs: the argument, else GATES_BASE, else default_base; no base runs them.
proofs_needed() {
  local base=${1:-} file
  [ -n "$base" ] || base=${GATES_BASE:-}
  [ -n "$base" ] || base=$(default_base) || base=
  if [ "${GATES_PROOFS:-}" = always ]; then
    say "yes: GATES_PROOFS=always"
    return 0
  fi
  if [ -z "$base" ]; then
    say "yes: no base commit, so the proofs run"
    return 0
  fi
  if ! git rev-parse --verify -q "$base^{commit}" >/dev/null; then
    say "yes: unknown base commit ${base}, so the proofs run"
    return 0
  fi
  while IFS= read -r file; do
    if proof_file "$file"; then
      say "yes: ${file} changed against ${base}"
      return 0
    fi
  done < <(changed_since "$base")
  say "no: no proof file changed against ${base}"
}

# run_proofs_if_needed: the proofs of a run of all checks, skipped when no proof file changed.
run_proofs_if_needed() {
  local verdict
  verdict=$(proofs_needed "")
  case "$verdict" in
    yes:*)
      say "proofs needed: ${verdict#yes: }"
      check_proofs ;;
    *)
      say "proofs skipped: ${verdict#no: }"
      return 0 ;;
  esac
}

# --- architecture -----------------------------------------------------------

# only_in <crate regex> <allowed files...>: every src file naming the crate is allowed.
only_in() {
  local pattern=$1 file bad=0 dirs=() dir
  shift
  for dir in src crates/*/src; do
    if [ -d "$dir" ]; then dirs+=("$dir"); fi
  done
  while IFS= read -r file; do
    # The allowed files are named from the crate's own src/.
    if ! printf '%s\n' "$@" | grep -qxF "src/${file#*src/}"; then
      say "src crate boundary: ${file} uses a crate it may not ($pattern)"
      bad=1
    fi
  done < <(grep -rlE "$pattern" "${dirs[@]}" 2>/dev/null)
  return "$bad"
}

# has_ael <rev>: the commit holds an .ael/ folder.
has_ael() {
  git ls-tree -r --name-only "$1" -- .ael 2>/dev/null | grep -q .
}

# The map may only grow. A change under .ael/ is additive when the edit rules below hold and
# every Rust file of the base that still exists is forbidden from at least what it was.
WAIVER_RE='ael\.change|waivers'
MAP_BAD=0

# map_say <file> <line> <text>: one violation of the map, "file<TAB>line<TAB>text".
map_say() {
  printf '%s\t%s\t%s\n' "$1" "$2" "$3"
  MAP_BAD=1
}

# map_edit_reasons <base>: edits that are never additive: .ael/kcl.mod changed, a line added
# under .ael/ that names a waiver or imports ael.change, a file added under .ael/changes/.
map_edit_reasons() {
  local base=$1 file line text
  if ! git diff --quiet "$base" -- .ael/kcl.mod 2>/dev/null; then
    map_say .ael/kcl.mod 1 "changes .ael/kcl.mod"
  fi
  while IFS= read -r file; do
    case "$file" in .ael/*) ;; *) continue ;; esac
    [ -f "$file" ] || continue
    case "$file" in
      .ael/changes/*)
        git cat-file -e "$base:$file" 2>/dev/null ||
          map_say "$file" 1 "adds a file under .ael/changes/ (a waiver)" ;;
    esac
    while IFS=$'\t' read -r line text; do
      if printf '%s' "$text" | grep -qE "$WAIVER_RE"; then
        map_say "$file" "$line" "adds a waiver or an ael.change import"
      fi
    done < <(added_lines "$base" "$file")
  done < <(changed_since "$base")
}

# rust_map_reasons <base>: contracts from ael of the base (unpacked from git archive) and of
# the working tree, for every Rust file of the base that still exists (renamed ones compared
# with their old path). Only items with status ok on both sides count.
rust_map_reasons() {
  local base=$1 work rc
  work=$(mktemp -d) || return 1
  if ! { mkdir -p "$work/base" && git archive "$base" | tar -x -C "$work/base" &&
    git diff -M --name-status "$base" >"$work/names" &&
    git ls-tree -r --name-only "$base" >"$work/listing"; }; then
    rm -rf "$work"
    map_say map 1 "the base ${base} could not be read"
    return 1
  fi
  python3 -I - "$work" <<'PY'
import json, os, subprocess, sys

work = sys.argv[1]


def pairs():
    renamed, gone = {}, set()
    with open(os.path.join(work, "names"), encoding="utf-8") as names:
        for line in names:
            parts = line.rstrip("\n").split("\t")
            if parts[0].startswith("R"):
                renamed[parts[1]] = parts[2]
            elif parts[0] == "D":
                gone.add(parts[1])
    with open(os.path.join(work, "listing"), encoding="utf-8") as listing:
        for old in listing.read().splitlines():
            if old.endswith(".rs") and old not in gone:
                yield old, renamed.get(old, old)


def contract(root, files):
    if not files:
        return {}
    proc = subprocess.run(
        ["ael", "--root", root, "contract", "--json", *files],
        capture_output=True, text=True, check=False,
        env={**os.environ, "AEL_NO_DAEMON": "1"},
    )
    result = {}
    for item in json.loads(proc.stdout)["items"]:
        forbids = (item.get("contract") or {}).get("forbids") or []
        ok = item.get("status") == "ok"
        result[item["file"]] = {f["target"] for f in forbids} if ok else None
    return result


def reasons():
    found = list(pairs())
    before = contract(os.path.join(work, "base"), [old for old, _ in found])
    after = contract(".", [new for _, new in found])
    for old, new in found:
        was, now = before.get(old), after.get(new)
        if was is None:
            continue
        if now is None:
            yield f"{new}\t1\tthe edit contract could not be read after the change"
            continue
        for target in sorted(was - now):
            yield f"{new}\t1\tforbids {target} in the base, not in the change"


try:
    lines = list(reasons())
except (OSError, ValueError, KeyError, TypeError) as err:
    lines = [f"map\t1\tthe edit contract could not be read: {err}"]
for line in lines:
    print(line)
sys.exit(1 if lines else 0)
PY
  rc=$?
  rm -rf "$work"
  return "$rc"
}

# map_reasons <base>: "file<TAB>line<TAB>text" for every change that is not additive against
# <base>. Nothing when the base has no .ael/. Returns 1 if any.
map_reasons() {
  local base=$1
  has_ael "$base" || return 0
  MAP_BAD=0
  map_edit_reasons "$base"
  rust_map_reasons "$base" || MAP_BAD=1
  [ "$MAP_BAD" -eq 0 ]
}

# check_map <base>: ael's own check of the map. An unchanged .ael/ is checked as today. A
# change is accepted with --yes only when it is additive against <base>.
check_map() {
  local base=$1 report rc=0 file line text
  if ! changed_since "$base" | grep -q '^\.ael/'; then
    ael check --strict
    return
  fi
  report=$(map_reasons "$base")
  rc=$?
  # A ban that a file can no longer carry, as when it moves to the command line crate, is
  # lifted by the same maintainer row that the guards honour, read from the base commit.
  if [ "$rc" -ne 0 ]; then
    local kept='' EXC_TEXT
    EXC_TEXT=$(git show "$base:$EXCEPTIONS" 2>/dev/null)
    while IFS=$'\t' read -r file line text; do
      [ -n "$file" ] || continue
      if excepted "$file" ael; then
        say "architecture: excepted ${file}: ${text}"
      else
        kept+="${file}"$'\t'"${line}"$'\t'"${text}"$'\n'
      fi
    done <<<"$report"
    report=${kept%$'\n'}
    [ -n "$report" ] || rc=0
  fi
  if [ "$rc" -ne 0 ]; then
    while IFS=$'\t' read -r file line text; do
      say "architecture: ${file}:${line}: ${text}"
    done <<<"$report"
    say "architecture: the change to .ael/ is not additive against ${base}, so it is not accepted"
    return 1
  fi
  if has_ael "$base"; then
    ael check --strict --yes --base "$base"
  else
    ael check --strict
  fi
}

check_architecture() {
  need ael "npm install -g @0xff-ai/ael@${AEL_VERSION}" || return 1
  local rc=0
  check_map "${GATES_BASE:-HEAD}" || rc=1
  # shellcheck disable=SC2046 # one argument per module file of the index
  only_in '\brusqlite\b' src/index.rs src/vectors.rs \
    $(find src/index crates/*/src/index -name '*.rs' 2>/dev/null | sed 's#^crates/[^/]*/##') || rc=1
  only_in '\breqwest\b' src/embed/fetch.rs || rc=1
  return "$rc"
}

# --- guards -----------------------------------------------------------------

BASE=
EXC_TEXT=

default_base() {
  local b
  for b in origin/main main; do
    if git rev-parse --verify -q "$b" >/dev/null; then
      printf '%s\n' "$b"
      return 0
    fi
  done
  return 1
}

# The working tree, untracked files included, as a tree object. git then sees a moved file
# as a move whether or not it was staged: its old lines are not new and its removed tests
# are still found.
WORK_TREE=
work_tree() {
  [ -z "$WORK_TREE" ] || return 0
  local idx
  idx=$(mktemp)
  # -p keeps the time of the index: with a newer one, git takes a file rewritten with the
  # same size in that same instant for unchanged.
  cp -p "$(git rev-parse --git-path index)" "$idx" 2>/dev/null || :
  GIT_INDEX_FILE="$idx" git add -A . >/dev/null 2>&1
  WORK_TREE=$(GIT_INDEX_FILE="$idx" git write-tree)
  rm -f "$idx"
}

# old_path <base> <file>: the path <file> had in <base> when the change moved it, else nothing.
old_path() {
  work_tree
  git diff -M --name-status "$1" "$WORK_TREE" |
    awk -F'\t' -v f="$2" '$1 ~ /^R/ && $3 == f { print $2; exit }'
}

# file_diff <base> <file>: the change to <file>, against its old path when it was moved.
file_diff() {
  local old
  work_tree
  old=$(old_path "$1" "$2")
  git diff -M -U0 "$1" "$WORK_TREE" -- ${old:+"$old"} "$2"
}

# added_lines <base> <file>: "line<TAB>text" for every line the change adds to <file>.
added_lines() {
  file_diff "$1" "$2" | awk '
    /^@@/ { split($3, a, ","); n = substr(a[1], 2) + 0; next }
    /^(\+\+\+|---)/ { next }
    /^\+/ { print n "\t" substr($0, 2); n++ }'
}

# removed_lines <base> <file>: "line<TAB>text" for every line the change removes.
removed_lines() {
  file_diff "$1" "$2" | awk '
    /^@@/ { split($2, a, ","); n = substr(a[1], 2) + 0; next }
    /^(\+\+\+|---)/ { next }
    /^-/ { print n "\t" substr($0, 2); n++ }'
}

# excepted <file> <rule>: a row of the exceptions file names both.
excepted() {
  printf '%s\n' "$EXC_TEXT" | grep -F "| $1 |" | grep -qF "| $2 |"
}

FINDINGS=0
BOOTSTRAP=0
BOOTSTRAP_USED=0
MODEL_IGNORE_USED=0
# The one ignore the bootstrap change may add: the test that downloads the real model.
MODEL_IGNORE='#[ignore = "downloads the real model and ONNX Runtime"]'

# finding <file> <line> <rule> <what>: a failure unless the exceptions file excuses it.
finding() {
  if excepted "$1" "$3"; then
    say "guards: excepted ${1}:${2} (${3}): ${4}"
    return 0
  fi
  say "guards: ${1}:${2}: ${4}. Lift it only with a row in ${EXCEPTIONS} (| ${1} | ${3} | reason |), added in the base commit."
  FINDINGS=$((FINDINGS + 1))
}

# A line in src/ that adds an allow, an expect or a coverage exclusion.
ALLOW_RE='#!?\[(allow|expect)\(|cfg_attr\(.*\b(allow|expect)\(|coverage(_nightly)?\(off\)|#\[coverage|no_coverage|llvm-cov:ignore|cfg\((not\()?coverage\)|LCOV_EX[C]L'

# The one attribute that lets the test code of the library and of the binary use the
# string and cast lints (operator decision 5). Accepted as written, in these two files only.
CFG_TEST_ALLOW='#![cfg_attr(test, allow(clippy::string_slice, clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap))]'

# cfg_test_span <file>: "first last" lines of the test-exemption attribute, or nothing.
cfg_test_span() {
  awk '/^#!\[cfg_attr\(/ && !s { s = NR } s && !e && /\)\]/ { e = NR } END { if (s) print s, e }' "$1"
}

# guard_test_exemption <file>: the test-exemption attribute of src/lib.rs and src/main.rs is
# compared as a block with whitespace and commas removed, so rustfmt's line breaks do not
# matter but one lint more does.
guard_test_exemption() {
  local file=$1 s e
  read -r s e <<<"$(cfg_test_span "$file")"
  [ -n "${s:-}" ] || return 0
  if [ "$(sed -n "${s},${e:-$s}p" "$file" | tr -d '[:space:],')" != "$(printf '%s' "$CFG_TEST_ALLOW" | tr -d '[:space:],')" ]; then
    finding "$file" "$s" allow "changes the test-exemption attribute: it may only read as written"
  fi
}

# is_crate_root <file>: a lib.rs or main.rs, where the test-exemption attribute may stand.
is_crate_root() {
  case "$1" in src/lib.rs | src/main.rs | crates/*/src/lib.rs | crates/*/src/main.rs) return 0 ;; esac
  return 1
}

guard_allow() {
  local base=$1 file line text s e
  while IFS= read -r file; do
    case "$file" in src/*.rs | crates/*/src/*.rs) ;; *) continue ;; esac
    [ -f "$file" ] || continue
    read -r s e <<<"$(cfg_test_span "$file" 2>/dev/null)"
    while IFS=$'\t' read -r line text; do
      # Lines of the test-exemption block are judged by guard_test_exemption, as a block.
      if is_crate_root "$file" && [ -n "${s:-}" ] &&
        [ "$line" -ge "$s" ] && [ "$line" -le "$e" ]; then
        continue
      fi
      if printf '%s' "$text" | grep -qE "$ALLOW_RE"; then
        if [ "$BOOTSTRAP" -eq 1 ] && [[ $file =~ ^(crates/basamento-core/)?src/lib\.rs$ ]] &&
          [ "$text" = '#[allow(unsafe_code)]' ] && [ "$BOOTSTRAP_USED" -eq 0 ]; then
          BOOTSTRAP_USED=1
          say "guards: bootstrap exception ${file}:${line}: the sqlite-vec registration"
          continue
        fi
        finding "$file" "$line" allow "adds an #[allow], #[expect] or coverage exclusion"
      fi
    done < <(added_lines "$base" "$file")
  done < <(changed_files "$base")
}

# changed_files <base>: every path the change touches; a moved file under its new path.
changed_files() {
  work_tree
  git diff -M --name-only "$1" "$WORK_TREE" | sort -u
}

# count_pattern <base or -> <regex> <paths...>: matches in the base commit or the tree.
count_pattern() {
  local rev=$1 re=$2
  shift 2
  if [ "$rev" = - ]; then
    grep -rhE "$re" "$@" 2>/dev/null | wc -l
  else
    git grep -hE "$re" "$rev" -- "$@" 2>/dev/null | wc -l
  fi
}

TEST_RE='^[[:space:]]*#\[(test|kani::proof)\]'

# test_block <line>: from stdin, the test or proof that starts at <line>, on one line and
# without spaces, up to the brace that closes it at its own indentation.
test_block() {
  awk -v from="$1" '
    NR < from { next }
    NR == from { match($0, /^[ \t]*/); indent = substr($0, 1, RLENGTH) }
    { closing = ($0 == indent "}"); text = $0; gsub(/[ \t]/, "", text); printf "%s", text }
    closing { exit }'
}

# blocks_of <base or ->: every test and proof of src/ and tests/, one per line, as
# test_block prints it. "-" reads the working tree.
blocks_of() {
  local rev=$1 file
  if [ "$rev" = - ]; then
    find src tests crates -name '*.rs' 2>/dev/null
  else
    git ls-tree -r --name-only "$rev" -- src tests crates | grep '\.rs$'
  fi | while IFS= read -r file; do
    if [ "$rev" = - ]; then cat "$file"; else git show "$rev:$file"; fi | RE="$TEST_RE" awk '
      !inside && $0 ~ ENVIRON["RE"] { inside = 1; match($0, /^[ \t]*/); indent = substr($0, 1, RLENGTH) }
      inside { closing = ($0 == indent "}"); text = $0; gsub(/[ \t]/, "", text); printf "%s", text
               if (closing) { inside = 0; print "" } }
      END { if (inside) print "" }'
  done
}

guard_tests() {
  local base=$1 file line text old block before= after=
  # Every removed test or proof line is a finding, even when the same change adds one
  # elsewhere: a count alone would let a move hide a removal. A test that is still there
  # word for word, in this or another file, was moved and is not a finding.
  while IFS= read -r file; do
    while IFS=$'\t' read -r line text; do
      if printf '%s' "$text" | grep -qE "$TEST_RE"; then
        if [ -z "$before" ]; then
          before=$(blocks_of "$base")
          after=$(blocks_of -)
        fi
        old=$(old_path "$base" "$file")
        block=$(git show "$base:${old:-$file}" 2>/dev/null | test_block "$line")
        if [ -n "$block" ] &&
          [ "$(grep -cxF -- "$block" <<<"$after")" -ge "$(grep -cxF -- "$block" <<<"$before")" ]; then
          say "guards: moved unchanged ${file}:${line} (test)"
          continue
        fi
        finding "$file" "$line" test "removes a test or a proof"
      fi
    done < <(removed_lines "$base" "$file")
  done < <(changed_files "$base")
  while IFS= read -r file; do
    case "$file" in src/* | tests/* | crates/*) ;; *) continue ;; esac
    [ -f "$file" ] || continue
    while IFS=$'\t' read -r line text; do
      if printf '%s' "$text" | grep -qE '^[[:space:]]*#\[ignore'; then
        if [ "$BOOTSTRAP" -eq 1 ] && [[ $file =~ ^(crates/basamento-core/)?tests/model\.rs$ ]] &&
          [ "$(printf '%s' "$text" | sed 's/^[[:space:]]*//')" = "$MODEL_IGNORE" ] &&
          [ "$MODEL_IGNORE_USED" -eq 0 ]; then
          MODEL_IGNORE_USED=1
          say "guards: bootstrap exception ${file}:${line}: the model download test"
          continue
        fi
        finding "$file" "$line" test "ignores a test"
      fi
    done < <(added_lines "$base" "$file")
  done < <(changed_files "$base")
}

FORBID_RE='ael\.Forbid\('

guard_forbids() {
  local base=$1 file line text
  while IFS= read -r file; do
    case "$file" in .ael/*) ;; *) continue ;; esac
    while IFS=$'\t' read -r line text; do
      if printf '%s' "$text" | grep -qE "$FORBID_RE"; then
        finding "$file" "$line" forbid "removes an ael.Forbid"
      fi
    done < <(removed_lines "$base" "$file")
  done < <(changed_files "$base")
}

# guard_map <base>: the architecture map may only grow against <base> (rule ael).
guard_map() {
  local base=$1 file line text
  while IFS=$'\t' read -r file line text; do
    finding "$file" "$line" ael "$text"
  done < <(map_reasons "$base")
}

# A coverage exclusion in the script or in the cargo configuration: the regex that
# filters files out of the report. Written as re[g]ex so this line does not match itself.
guard_coverage_config() {
  local base=$1 file line text
  while IFS= read -r file; do
    case "$file" in scripts/* | .cargo/*) ;; *) continue ;; esac
    [ -f "$file" ] || continue
    while IFS=$'\t' read -r line text; do
      if printf '%s' "$text" | grep -qE 'ignore-filename-re[g]ex|LCOV_EX[C]L|cfg\((not\()?coverage\)'; then
        finding "$file" "$line" allow "adds a coverage exclusion"
      fi
    done < <(added_lines "$base" "$file")
  done < <(changed_files "$base")
}

guard_thresholds() {
  local base=$1 old new file line text
  if git cat-file -e "$base:scripts/gates.sh" 2>/dev/null; then
    old=$(git show "$base:scripts/gates.sh" | sed -n 's/^COVERAGE_MIN=\([0-9]*\)$/\1/p')
    new=$(sed -n 's/^COVERAGE_MIN=\([0-9]*\)$/\1/p' scripts/gates.sh)
    if [ -n "$old" ] && [ "${new:-0}" -lt "$old" ]; then
      finding scripts/gates.sh "$(grep -n '^COVERAGE_MIN=' scripts/gates.sh | cut -d: -f1)" threshold \
        "lowers the coverage threshold from ${old} to ${new:-nothing}"
    fi
  fi
  file=Cargo.toml
  while IFS=$'\t' read -r line text; do
    # A table that moved (into [workspace.lints]) keeps the line: that weakens nothing.
    if printf '%s' "$text" | grep -qE '^[a-z_]+ = "(deny|forbid)"' && ! grep -qxF -- "$text" "$file"; then
      finding "$file" "$line" threshold "weakens a [lints] level"
    fi
  done < <(removed_lines "$base" "$file")
}

check_guards() {
  local base=${1:-} rc=0
  if [ -z "$base" ]; then
    base=$(default_base) || { say "no base commit: pass one, or fetch origin/main"; return 1; }
  fi
  git rev-parse --verify -q "$base^{commit}" >/dev/null || { say "unknown base commit: $base"; return 1; }
  # The base commit that has no scripts/gates.sh is the bootstrap: its own lines count,
  # and the one line it may add is the sqlite-vec registration, fixed here. No file
  # can excuse anything in that case.
  BOOTSTRAP=0
  if git cat-file -e "$base:scripts/gates.sh" 2>/dev/null; then
    EXC_TEXT=$(git show "$base:$EXCEPTIONS" 2>/dev/null)
  else
    BOOTSTRAP=1
    EXC_TEXT=
  fi
  FINDINGS=0
  BOOTSTRAP_USED=0
  MODEL_IGNORE_USED=0
  work_tree
  for file in src/lib.rs src/main.rs crates/*/src/lib.rs crates/*/src/main.rs; do
    [ -f "$file" ] && guard_test_exemption "$file"
  done
  guard_allow "$base"
  guard_tests "$base"
  guard_forbids "$base"
  guard_map "$base"
  guard_thresholds "$base"
  guard_coverage_config "$base"
  if [ "$FINDINGS" -gt 0 ]; then
    say "guards: ${FINDINGS} finding(s) against ${base}"
    rc=1
  else
    say "guards: no finding against ${base}"
  fi
  return "$rc"
}

# --- driver -----------------------------------------------------------------

run() {
  local name=$1
  shift
  say "== ${name}"
  if "$@"; then
    say "PASS ${name}"
  else
    say "FAIL ${name}"
    FAILED+=("$name")
  fi
}

ALL_CHECKS=(lints coverage proofs architecture guards)

main() {
  local check=${1:-all}
  case "$check" in
    all)
      for check in "${ALL_CHECKS[@]}"; do
        case "$check" in
          guards) run guards check_guards ;;
          proofs) run proofs run_proofs_if_needed ;;
          *) run "$check" "check_${check}" ;;
        esac
      done
      ;;
    lints | coverage | proofs | architecture)
      run "$check" "check_${check}" ;;
    guards)
      run guards check_guards "${2:-}" ;;
    proofs-needed)
      proofs_needed "${2:-}"
      return 0 ;;
    *)
      say "unknown check: $check (lints, coverage, proofs, architecture, guards, proofs-needed)"
      return 70 ;;
  esac
  if [ "${#FAILED[@]}" -gt 0 ]; then
    say "FAILED: ${FAILED[*]}"
    return 1
  fi
  say "ALL GATES PASSED"
  return 0
}

main "$@"
