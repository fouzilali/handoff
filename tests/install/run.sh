#!/bin/sh
# Tests of install.sh (specification section 9, Install).
#
#   sh tests/install/run.sh              under /bin/sh, and under dash when
#                                        this machine has one
#   sh tests/install/run.sh dash ksh     under the shells named
#
# The exit status is 0 when every test passed, and 1 otherwise. A test that
# cannot run on this machine is named as skipped.
#
# What the tests use:
#   - A server on 127.0.0.1 (server.py) that serves stand-in binaries, over
#     plain http and over https. No other host is ever contacted. The
#     certificate of the https side is made for the run with openssl, and no
#     machine trusts it: a run trusts it only when its test says so.
#   - A PATH that holds only stand-ins: a `uname` that says what the test
#     wants, and one small wrapper for each command install.sh needs. So a
#     test chooses the platform, and takes a command away.
#   - A pseudo-terminal (terminal.py), because `handoff init` runs only at a
#     terminal and install.sh looks for one before it downloads anything.
#   - A copy of install.sh made the way a release makes it: five lines are
#     filled in, the place the files are downloaded from and the SHA-256 of
#     each of the four binaries. Nothing in the environment can move the
#     place or stand in for a checksum, and tests prove it.
#
# Nothing is written outside one temporary folder, which is removed at the
# end. The home folder, the temporary folder and the working directory of
# every run are empty folders of the test, and each test checks that the
# script left nothing in them.
#
# Two tests wait until curl gives up a download that stalls, which it does
# after half a minute. They run once, under the first shell.
#
# Set INSTALL_TEST_VERBOSE=1 to have every test named as it passes. Set
# INSTALL_TEST_EVERY_BYTE=1 to also cut the script after every single byte.
# That takes a few minutes for each shell.
#
# It needs python3 and curl. The tests over https need openssl as well, and
# are named as skipped on a machine without it.

set -u

here=$(cd "$(dirname "$0")" && pwd) || exit 1
root=$(cd "$here/../.." && pwd) || exit 1
script=$root/install.sh

TARGETS='aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl'

# 64 digits, as long as a SHA-256.
zeros=0000000000000000000000000000000000000000000000000000000000000000

failures=0
tests=0
skipped=0
copies=0
server_pid=''
work=''

# Stops the server and removes everything the tests made.
tidy() {
    if [ -n "$server_pid" ]; then
        kill "$server_pid" 2>/dev/null
        wait "$server_pid" 2>/dev/null
        server_pid=''
    fi
    if [ -n "$work" ]; then
        rm -rf -- "$work"
        work=''
    fi
}
trap tidy EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

# The tests cannot run at all.
stop() {
    printf 'tests/install/run.sh: %s\n' "$1" >&2
    exit 1
}

python=$(command -v python3) || stop 'python3 is needed and was not found'
command -v curl > /dev/null 2>&1 || stop 'curl is needed and was not found'
cat=$(command -v cat) || stop 'cat was not found'
env=$(command -v env) || stop 'env was not found'
[ -f "$script" ] || stop "there is no $script"

work=$(mktemp -d "${TMPDIR:-/tmp}/handoff-install-tests.XXXXXX") || stop 'could not make a temporary folder'
# The folder as the system names it, so that paths can be compared.
work=$(cd "$work" && pwd -P) || stop 'could not enter the temporary folder'
www=$work/www
tools=$work/tools
mkdir -p "$www" "$tools" "$work/tests" "$work/copies" "$work/fill"

# ---------------------------------------------------------------------------
# The PATH of stand-ins
# ---------------------------------------------------------------------------

# wrap NAME: a folder tools/NAME that holds a stand-in running this machine's
# NAME. Fails when the machine has none.
wrap() {
    real=$(command -v "$1") || return 1
    mkdir -p "$tools/$1"
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$real" > "$tools/$1/$1"
    chmod 755 "$tools/$1/$1"
}

mkdir -p "$tools/base"
for tool in mktemp rm chmod wc; do
    wrap "$tool" || stop "$tool was not found"
    mv "$tools/$tool/$tool" "$tools/base/$tool"
    rmdir "$tools/$tool"
done

# The platform is what the test says it is.
cat > "$tools/base/uname" <<'EOF'
#!/bin/sh
case "${1:-}" in
    -s) printf '%s\n' "$FAKE_OS" ;;
    -m) printf '%s\n' "$FAKE_MACHINE" ;;
    *) exit 1 ;;
esac
EOF

# macOS on Apple silicon answers 1, also to a shell that runs under Rosetta.
# An Intel Mac does not know the name.
cat > "$tools/base/sysctl" <<'EOF'
#!/bin/sh
if [ "$*" = '-n hw.optional.arm64' ] && [ "${FAKE_ARM64:-}" = 1 ]; then
    printf '1\n'
    exit 0
fi
printf 'sysctl: unknown oid\n' >&2
exit 1
EOF

# A curl that contacts nothing. It writes down how it was called, and takes
# the file from a folder of the test, so a test can use an https address.
mkdir -p "$tools/fakecurl"
cat > "$tools/fakecurl/curl" <<'EOF'
#!/bin/sh
printf 'curl' >> "$CURL_RECORD"
output=''
url=''
previous=''
for argument in "$@"; do
    printf ' %s' "$argument" >> "$CURL_RECORD"
    if [ "$previous" = '--output' ]; then
        output=$argument
    fi
    previous=$argument
    url=$argument
done
printf '\n' >> "$CURL_RECORD"
file=$CURL_FILES/${url##*/}
if [ -n "$output" ] && [ -f "$file" ]; then
    while IFS= read -r line; do
        printf '%s\n' "$line"
    done < "$file" > "$output"
    exit 0
fi
exit 22
EOF

# A curl that contacts nothing either, and does not hold to --max-filesize:
# what it writes for the binary is one byte longer than 256 MiB, the most
# install.sh takes. The file is all holes, so it takes no room on the drive.
mkdir -p "$tools/hugecurl"
{
    printf '#!/bin/sh\npython="%s"\n' "$python"
    cat <<'EOF'
output=''
url=''
previous=''
for argument in "$@"; do
    if [ "$previous" = '--output' ]; then
        output=$argument
    fi
    previous=$argument
    url=$argument
done
[ -n "$output" ] || exit 2
case "$url" in
    */SHA256SUMS)
        while IFS= read -r line; do
            printf '%s\n' "$line"
        done < "$CURL_FILES/SHA256SUMS" > "$output"
        ;;
    *)
        "$python" -B -c 'import sys; open(sys.argv[1], "wb").truncate(256 * 1024 * 1024 + 1)' "$output"
        ;;
esac
EOF
} > "$tools/hugecurl/curl"
chmod 755 "$tools/base/uname" "$tools/base/sysctl" "$tools/fakecurl/curl" "$tools/hugecurl/curl"

# The same folder without mktemp.
mkdir -p "$tools/base-without-mktemp"
for tool in rm chmod wc uname sysctl; do
    cp "$tools/base/$tool" "$tools/base-without-mktemp/$tool"
done

wrap curl || stop 'curl was not found'
have_sha256sum=no
have_shasum=no
if wrap sha256sum; then have_sha256sum=yes; fi
if wrap shasum; then have_shasum=yes; fi
[ "$have_sha256sum" = yes ] || [ "$have_shasum" = yes ] || stop 'this machine has neither sha256sum nor shasum'

hash_tools=''
if [ "$have_sha256sum" = yes ]; then hash_tools="$hash_tools:$tools/sha256sum"; fi
if [ "$have_shasum" = yes ]; then hash_tools="$hash_tools:$tools/shasum"; fi
path_all="$tools/base:$tools/curl$hash_tools"
path_no_hash="$tools/base:$tools/curl"
path_no_curl="$tools/base$hash_tools"
path_no_mktemp="$tools/base-without-mktemp:$tools/curl$hash_tools"
path_fake_curl="$tools/base:$tools/fakecurl$hash_tools"
path_huge_curl="$tools/base:$tools/hugecurl$hash_tools"

# ---------------------------------------------------------------------------
# What the server serves
# ---------------------------------------------------------------------------

# standin FILE TARGET LABEL: a stand-in for the handoff binary. It writes
# down how it was run, asks one question as `init` does, and writes down
# the answer.
standin() {
    cat > "$1" <<EOF
#!/bin/sh
# A stand-in for the handoff binary of $2, from the folder $3, for the
# tests of install.sh.
if [ -t 0 ]; then stdin=terminal; else stdin=other; fi
if [ -t 1 ]; then stdout=terminal; else stdout=other; fi
{
    printf 'target=%s\n' '$2'
    printf 'from=%s\n' '$3'
    printf 'arguments=%s\n' "\$*"
    printf 'stdin=%s\n' "\$stdin"
    printf 'stdout=%s\n' "\$stdout"
    printf 'self=%s\n' "\$0"
    printf 'hub=%s\n' "\${HANDOFF_HUB:-}"
} >> "\$STANDIN_RECORD"
printf 'Handle: '
IFS= read -r answer || answer='(end of input)'
printf 'answer=%s\n' "\$answer" >> "\$STANDIN_RECORD"
exit "\${STANDIN_EXIT:-0}"
EOF
}

# sums FOLDER: prints the SHA256SUMS of the stand-ins in www/FOLDER, in the
# format of sha256sum. Python computes them, not the tools install.sh uses.
sums() {
    (
        cd "$www/$1" || exit 1
        "$python" -B -c '
import hashlib, sys
for name in sys.argv[1:]:
    with open(name, "rb") as file:
        print(hashlib.sha256(file.read()).hexdigest() + "  " + name)
' handoff-*
    )
}

# checksums FOLDER: writes down how a release whose binaries are the files
# in www/FOLDER, as they are now, fills in the four checksum lines of
# install.sh: one line of sed for each. `fill` uses it.
checksums() {
    sums "$1" | while read -r hash file; do
        line=SHA256_$(printf '%s' "${file#handoff-}" | tr 'abcdefghijklmnopqrstuvwxyz-' 'ABCDEFGHIJKLMNOPQRSTUVWXYZ_')
        printf "s|^    %s=''\$|    %s='%s'|\n" "$line" "$line" "$hash"
    done > "$work/fill/$1.sed"
}

# standins FOLDER: the four stand-ins in www/FOLDER, and the checksums a
# release of them writes into install.sh.
standins() {
    mkdir -p "$www/$1"
    for target in $TARGETS; do
        standin "$www/$1/handoff-$target" "$target" "$1"
    done
    checksums "$1"
}

standins release
sums release > "$www/release/SHA256SUMS"

standins other
sums other > "$www/other/SHA256SUMS"

# Every binary is another file than the one the release made. SHA256SUMS is
# the one of the release, which here is the folder `other`.
standins wrong-sum
sums other > "$www/wrong-sum/SHA256SUMS"

# No line for the Apple silicon build, but lines that nearly name it.
standins no-line
sums no-line | grep -v 'handoff-aarch64-apple-darwin' > "$www/no-line/SHA256SUMS"
sums no-line | sed -n 's/  handoff-aarch64-apple-darwin$/  other-handoff-aarch64-apple-darwin/p' >> "$www/no-line/SHA256SUMS"
sums no-line | sed -n 's/  handoff-aarch64-apple-darwin$/  handoff-aarch64-apple-darwin.old/p' >> "$www/no-line/SHA256SUMS"
sums no-line | sed -n 's/  handoff-aarch64-apple-darwin$/ handoff-aarch64-apple-darwin/p' >> "$www/no-line/SHA256SUMS"

# The checksums, in SHA256SUMS and in the copy of install.sh, are of the
# whole files, and the files are cut in half.
standins truncated
sums truncated > "$www/truncated/SHA256SUMS"
for target in $TARGETS; do
    size=$(($(wc -c < "$www/truncated/handoff-$target")))
    head -c "$((size / 2))" "$www/truncated/handoff-$target" > "$www/truncated/half"
    mv "$www/truncated/half" "$www/truncated/handoff-$target"
done

# The other form of sha256sum's line: a space and a star before the name.
standins star
sums star | sed 's/  / */' > "$www/star/SHA256SUMS"

# A SHA256SUMS with Windows line endings (CRLF).
standins crlf
sums crlf | "$python" -B -c 'import sys; sys.stdout.buffer.write(sys.stdin.buffer.read().replace(b"\n", b"\r\n"))' > "$www/crlf/SHA256SUMS"

# Two lines for one file that disagree. The first is the right one.
standins conflict
sums conflict > "$www/conflict/SHA256SUMS"
sums other >> "$www/conflict/SHA256SUMS"

# A line for the file whose first word is not a SHA-256.
standins not-a-hash
sums not-a-hash | sed 's/^./g/' > "$www/not-a-hash/SHA256SUMS"

# Lines that read as commands, before the right lines. Read as text, none
# of them is a line for a file of the release.
standins commands
{
    printf '%s\n' '$(: > run-1)  handoff-aarch64-apple-darwin'
    printf '%s\n' '`: > run-2`  handoff-aarch64-apple-darwin'
    printf '%s\n' '; : > run-3 ;  handoff-aarch64-apple-darwin'
    printf '%s\n' '* * handoff-aarch64-apple-darwin'
    sums commands
} > "$www/commands/SHA256SUMS"

# A line for the file whose first word is a command, before the right lines.
standins command-for-hash
{
    printf '%s\n' '$(:>run-4)  handoff-aarch64-apple-darwin'
    sums command-for-hash
} > "$www/command-for-hash/SHA256SUMS"

# A SHA256SUMS that starts with one line of 1 MiB. The right lines follow.
standins long-line
{
    head -c 1048576 /dev/zero | tr '\000' 'a'
    printf '\n'
    sums long-line
} > "$www/long-line/SHA256SUMS"

# A SHA256SUMS that is not too large, and starts with one line of 60000
# characters. The right lines follow.
standins long-line-within
{
    head -c 60000 /dev/zero | tr '\000' 'a'
    printf '\n'
    sums long-line-within
} > "$www/long-line-within/SHA256SUMS"

# A SHA256SUMS of a thousand lines for files the release does not have,
# about 90 KiB. The right lines follow.
standins many-lines
{
    count=0
    while [ "$count" -lt 1000 ]; do
        printf '%064d  not-a-file-of-the-release-%s\n' 0 "$count"
        count=$((count + 1))
    done
    sums many-lines
} > "$www/many-lines/SHA256SUMS"

# A file that matches its checksum and cannot be started.
mkdir -p "$www/cannot-run"
for target in $TARGETS; do
    printf '#!/nowhere/to/be/found\n' > "$www/cannot-run/handoff-$target"
done
sums cannot-run > "$www/cannot-run/SHA256SUMS"
checksums cannot-run

# ---------------------------------------------------------------------------
# The server
# ---------------------------------------------------------------------------

# A certificate for 127.0.0.1 and its key, made for this run and removed
# with it. A run of install.sh trusts it only when the test names it in
# CURL_CA_BUNDLE, which is curl's own name for the certificates it trusts.
tls=no
tls_why='this machine has no openssl'
if command -v openssl > /dev/null 2>&1; then
    tls_why='openssl could not make a certificate'
    cat > "$work/openssl.cnf" <<'EOF'
[req]
distinguished_name = name
x509_extensions = extensions
prompt = no

[name]
CN = 127.0.0.1

[extensions]
basicConstraints = critical, CA:TRUE
subjectAltName = IP:127.0.0.1
EOF
    if openssl req -x509 -newkey rsa:2048 -nodes -days 2 -config "$work/openssl.cnf" \
        -keyout "$work/tls.key" -out "$work/tls.crt" > /dev/null 2>&1 &&
        [ -s "$work/tls.key" ] && [ -s "$work/tls.crt" ]; then
        tls=yes
    fi
fi

server_log=$work/requests.log
: > "$server_log"
if [ "$tls" = yes ]; then
    "$python" -B "$here/server.py" "$www" "$work/port" "$server_log" "$work/tls.crt" "$work/tls.key" &
else
    "$python" -B "$here/server.py" "$www" "$work/port" "$server_log" &
fi
server_pid=$!
waited=0
while [ ! -s "$work/port" ]; do
    kill -0 "$server_pid" 2>/dev/null || stop 'the test server did not start'
    waited=$((waited + 1))
    [ "$waited" -le 120 ] || stop 'the test server did not start within two minutes'
    sleep 1
done
port=$(sed -n 1p "$work/port")
here_url=http://127.0.0.1:$port
# A port on which nothing listens. The server holds it, so that no other
# program can start listening there while the tests run.
dead_port=$(sed -n 2p "$work/port")
case "$port$dead_port" in
    '' | *[!0123456789]*) stop 'the test server did not say its ports' ;;
esac
# The same files over https.
tls_url=''
if [ "$tls" = yes ]; then
    tls_port=$(sed -n 3p "$work/port")
    case "$tls_port" in
        '' | *[!0123456789]*) stop 'the test server did not say its https port' ;;
    esac
    tls_url=https://127.0.0.1:$tls_port
fi

# ---------------------------------------------------------------------------
# What a test is made of
# ---------------------------------------------------------------------------

shell_name=''
shell_path=''

# begin NAME: starts a test, with a home folder, a temporary folder and a
# working directory of its own, on an Apple silicon Mac unless it says
# otherwise.
begin() {
    name=$1
    tests=$((tests + 1))
    failed=no
    dir=$work/tests/$tests
    mkdir -p "$dir/tmp" "$dir/home" "$dir/cwd"
    tmp=$dir/tmp
    log_mark=$(($(wc -l < "$server_log")))
    fake_os=Darwin
    fake_machine=arm64
    fake_arm64=''
    standin_exit=0
    tool_path=$path_all
    curl_files=$www/release
    code=''
}

# flunk WHY: the test that is running failed.
flunk() {
    if [ "$failed" = no ]; then
        failed=yes
        failures=$((failures + 1))
        printf 'FAILED  %s  [%s]\n' "$name" "$shell_name"
    fi
    printf '        %s\n' "$1"
}

# finish: ends a test. A failed one shows what the last run wrote.
finish() {
    if [ "$failed" = yes ]; then
        if [ -f "$dir/out" ]; then
            printf '        the run wrote:\n'
            # awk ends the last line also when the run did not.
            awk '{ print "        | " $0 }' "$dir/out"
        fi
    elif [ "${INSTALL_TEST_VERBOSE:-}" = 1 ]; then
        printf 'ok      %s  [%s]\n' "$name" "$shell_name"
    fi
}

# skip NAME WHY: a test this machine cannot run.
skip() {
    skipped=$((skipped + 1))
    printf 'skipped %s  [%s]: %s\n' "$1" "$shell_name" "$2"
}

# fill ADDRESS [FOLDER]: makes a copy of install.sh as a release makes it,
# and sets `copy` to it. The place is ADDRESS. The four checksums are those
# of the binaries the release made, which are the stand-ins of www/FOLDER,
# and of www/release when no folder is named. What is served at ADDRESS is
# another matter: a test may serve other files there than the release made.
fill() {
    copies=$((copies + 1))
    copy=$work/copies/install-$copies.sh
    sed -e "s|^    RELEASE_BASE_URL=''\$|    RELEASE_BASE_URL='$1'|" \
        -f "$work/fill/${2:-release}.sed" "$script" > "$copy"
}

# fill_place ADDRESS: a copy with the place filled in and no checksum, as a
# release would make it that filled in only the first of the five lines.
fill_place() {
    copies=$((copies + 1))
    copy=$work/copies/install-$copies.sh
    sed "s|^    RELEASE_BASE_URL=''\$|    RELEASE_BASE_URL='$1'|" "$script" > "$copy"
}

# change_checksum LINE VALUE: gives the copy another value on one of its
# checksum lines.
change_checksum() {
    sed "s|^    $1='.*'\$|    $1='$2'|" "$copy" > "$copy.changed"
    copy=$copy.changed
}

# run COMMAND...: runs a command as the test's person would: in the test's
# working directory, with nothing in the environment but the stand-in PATH
# and the test's folders. What it writes goes to the file `out`, and its
# exit status to `code`.
run() {
    : > "$dir/out"
    run_more "$dir/out" "$@"
}

# run_more FILE COMMAND...: the same, and what the command writes is added
# to FILE.
run_more() {
    written=$1
    shift
    (
        cd "$dir/cwd" || exit 99
        exec "$env" -i PATH="$tool_path" HOME="$dir/home" TMPDIR="$tmp" \
            FAKE_OS="$fake_os" FAKE_MACHINE="$fake_machine" FAKE_ARM64="$fake_arm64" \
            STANDIN_RECORD="$dir/record" STANDIN_EXIT="$standin_exit" \
            CURL_RECORD="$dir/curl" CURL_FILES="$curl_files" \
            "$@"
    ) >> "$written" 2>&1
    code=$?
}

# install: runs the copy as `sh install.sh` at a terminal, and types an
# answer when the stand-in asks.
#
# Python is always started with -B here. Without it, the Python that comes
# with macOS keeps compiled files in Library/Caches of the home folder, and
# every test checks that the home folder is left empty.
install() {
    run "$python" -B "$here/terminal.py" --when 'Handle: ' --send 'ada\n' -- \
        "$shell_path" "$copy" "$@"
}

# install_within SECONDS: the same, and a run that is not over after so many
# seconds is killed, which no test passes.
install_within() {
    run "$python" -B "$here/terminal.py" --limit "$1" --when 'Handle: ' --send 'ada\n' -- \
        "$shell_path" "$copy"
}

# install_trusting: the same, on a machine that trusts the certificate of
# the test server.
install_trusting() {
    run "$env" "CURL_CA_BUNDLE=$work/tls.crt" "$python" -B "$here/terminal.py" \
        --when 'Handle: ' --send 'ada\n' -- "$shell_path" "$copy"
}

# install_piped: runs the copy as `curl ... | sh` does: the shell reads the
# script from a pipe, at a terminal.
install_piped() {
    run "$python" -B "$here/terminal.py" --when 'Handle: ' --send 'ada\n' -- \
        /bin/sh -c '"$1" "$2" | "$3"' sh "$cat" "${1:-$copy}" "$shell_path"
}

expect_code() {
    [ "$code" -eq "$1" ] || flunk "the exit status was $code, not $1"
}

expect_said() {
    grep -qF -- "$1" "$dir/out" || flunk "it did not say: $1"
}

expect_not_said() {
    if grep -qF -- "$1" "$dir/out"; then flunk "it said: $1"; fi
}

# The run wrote exactly one line.
expect_one_line() {
    count=$(($(wc -l < "$dir/out")))
    [ "$count" -eq 1 ] || flunk "it wrote $count lines, not one"
}

# The stand-in for `handoff init` wrote this line down.
expect_record() {
    grep -qxF -- "$1" "$dir/record" 2>/dev/null || flunk "the stand-in did not record: $1"
}

# `handoff init` never ran.
expect_no_init() {
    [ ! -e "$dir/record" ] || flunk 'the downloaded file was run'
}

# The server was asked for exactly these files since the test began.
expect_requests() {
    got=$(tail -n "+$((log_mark + 1))" "$server_log" | paste -s -d ' ' -)
    [ "$got" = "$1" ] || flunk "the server was asked: ${got:-nothing}. Expected: ${1:-nothing}"
}

# The script left nothing behind: not in the temporary folder, not in the
# home folder and not in the working directory.
expect_nothing_left() {
    for folder in tmp home cwd; do
        left=$(ls -A "$dir/$folder")
        [ -z "$left" ] || flunk "it left in the $folder folder: $left"
    done
}

# What every refusal has in common: a failure, nothing run, nothing left.
expect_refusal() {
    expect_code 1
    expect_no_init
    expect_nothing_left
}

# What every install has in common, for the build TARGET served from FOLDER.
expect_install() {
    expect_code 0
    expect_record "target=$1"
    expect_record "from=$2"
    expect_record 'arguments=init'
    expect_record 'stdin=terminal'
    expect_record 'stdout=terminal'
    expect_record 'answer=ada'
    expect_nothing_left
    # The file that ran was in the temporary folder, and is gone.
    self=$(sed -n 's/^self=//p' "$dir/record" 2>/dev/null)
    case "$self" in
        "$dir/tmp/"*/handoff) [ ! -e "$self" ] || flunk "the downloaded file is still there: $self" ;;
        *) flunk "the downloaded file ran from outside the temporary folder: $self" ;;
    esac
}

# ---------------------------------------------------------------------------
# Tests that read the script
# ---------------------------------------------------------------------------

static_tests() {
    shell_name='static'

    begin 'the script has exactly five lines for the release to fill in'
    for line in RELEASE_BASE_URL SHA256_AARCH64_APPLE_DARWIN SHA256_X86_64_APPLE_DARWIN \
        SHA256_X86_64_UNKNOWN_LINUX_MUSL SHA256_AARCH64_UNKNOWN_LINUX_MUSL; do
        count=$(grep -c "$line=" "$script")
        [ "$count" -eq 1 ] || flunk "$line is given a value on $count lines"
        count=$(grep -c "^    $line=''\$" "$script")
        [ "$count" -eq 1 ] || flunk "the line is not exactly \"    $line=''\""
    done
    # No other line is an empty value in single quotes at that depth.
    count=$(grep -c "^    [A-Z0-9_]*=''\$" "$script")
    [ "$count" -eq 5 ] || flunk "$count lines look like one for the release to fill in"
    finish

    begin 'filling in the five lines changes no other line of the script'
    fill 'https://releases.example.invalid/v1'
    for line in RELEASE_BASE_URL SHA256_AARCH64_APPLE_DARWIN SHA256_X86_64_APPLE_DARWIN \
        SHA256_X86_64_UNKNOWN_LINUX_MUSL SHA256_AARCH64_UNKNOWN_LINUX_MUSL; do
        if grep -q "^    $line=''\$" "$copy"; then flunk "$line was not filled in"; fi
    done
    [ "$(($(wc -l < "$copy")))" -eq "$(($(wc -l < "$script")))" ] || flunk 'the copy has another number of lines'
    # awk counts them, and not diff: the diff of busybox writes another
    # format than the others do.
    changed=$(awk '
        NR == FNR { line[FNR] = $0; next }
        line[FNR] != $0 { count++ }
        END { print count + 0 }
    ' "$script" "$copy")
    [ "$changed" -eq 5 ] || flunk "$changed lines differ, not five"
    for target in $TARGETS; do
        hash=$(sed -n "s/  handoff-$target\$//p" "$www/release/SHA256SUMS")
        grep -q "^    SHA256_[A-Z0-9_]*='$hash'\$" "$copy" || flunk "the copy does not hold the checksum of handoff-$target"
    done
    finish

    begin 'the script ends with its one call, and a newline'
    last=$(tail -n 1 "$script")
    [ "$last" = '_handoff_install "$#"' ] || flunk "the last line is: $last"
    [ "$(tail -c 1 "$script" | od -An -c | tr -d ' ')" = '\n' ] || flunk 'the script does not end with a newline'
    # Outside the one function there are only comments and empty lines.
    outside=$(awk '
        /^_handoff_install\(\) \{$/ { inside = 1; next }
        inside && /^\}$/ { inside = 0; next }
        !inside && !/^#/ && !/^$/ { print }
    ' "$script")
    [ "$outside" = '_handoff_install "$#"' ] || flunk "outside the function there is: $outside"
    finish

    begin 'the script is plain ASCII and has no eval, no sudo and no construct of bash'
    if LC_ALL=C grep -n '[^ -~]' "$script" > "$dir/found"; then
        flunk "there are bytes that are not printable ASCII, or tabs: line $(sed -n 1p "$dir/found")"
    fi
    # Comment lines may say anything. This is a crude check: running under
    # dash is the real one, and shellcheck is not run here.
    grep -v '^ *#' "$script" > "$dir/code"
    for word in eval sudo su doas local function source declare typeset echo let select; do
        if grep -E "(^|[^A-Za-z0-9_-])$word([^A-Za-z0-9_-]|\$)" "$dir/code" > "$dir/found"; then
            flunk "the word $word is used: $(sed -n 1p "$dir/found")"
        fi
    done
    for construct in '[[' '<<<' '&>' ' == ' '=(' '$'"'" '<(' '${!' '|&'; do
        if grep -F -- "$construct" "$dir/code" > "$dir/found"; then
            flunk "the construct $construct is used: $(sed -n 1p "$dir/found")"
        fi
    done
    finish

    begin 'every expansion in the script is in double quotes, or is the right side of an assignment'
    # Also crude, and strict: it reads one line at a time, so a quoted text
    # must end on the line it starts on. shellcheck is the tool for this,
    # and it is not run here.
    awk '
        /^ *#/ { next }
        {
            single = 0
            double = 0
            for (i = 1; i <= length($0); i++) {
                c = substr($0, i, 1)
                if (single) {
                    if (c == "\047") single = 0
                    continue
                }
                if (c == "\\") { i++; continue }
                if (c == "\"") { double = !double; continue }
                if (c == "\047" && !double) { single = 1; continue }
                if (c == "$" && !double && substr($0, 1, i - 1) !~ /(^|[ ;])[A-Za-z_][A-Za-z0-9_]*=$/) {
                    print NR ": " $0
                    next
                }
            }
            if (single || double) print NR ": (a quoted text does not end on this line) " $0
        }
    ' "$script" > "$dir/found"
    [ ! -s "$dir/found" ] || flunk "line $(sed -n 1p "$dir/found")"
    finish
}

# ---------------------------------------------------------------------------
# Tests that run the script under one shell
# ---------------------------------------------------------------------------

# platform OS MACHINE ARM64 TARGET: this platform gets this build.
platform() {
    begin "the right file for $1 $2${3:+ (Apple silicon under Rosetta)}: $4"
    fake_os=$1
    fake_machine=$2
    fake_arm64=$3
    fill "$here_url/release"
    install
    expect_install "$4" release
    expect_requests "GET /release/SHA256SUMS GET /release/handoff-$4"
    finish
}

# no_build OS MACHINE SAYS: this platform has no build, and nothing is asked for.
no_build() {
    begin "no build for $1 $2"
    fake_os=$1
    fake_machine=$2
    fill "$here_url/release"
    install
    expect_refusal
    expect_said "$3"
    expect_requests ''
    finish
}

# bad_place ADDRESS SAYS: a copy with this address downloads nothing. The
# curl on the PATH is the one that contacts nothing, so that no host is
# reached even if the script is wrong.
bad_place() {
    begin "a copy that names $1 downloads nothing"
    tool_path=$path_fake_curl
    fill "$1"
    install
    expect_refusal
    expect_said "$2"
    [ ! -e "$dir/curl" ] || flunk "curl was called: $(cat "$dir/curl")"
    expect_requests ''
    finish
}

# bad_checksum WHAT VALUE: a copy whose checksum for this machine's build is
# VALUE, which is no SHA-256, downloads nothing and runs nothing.
bad_checksum() {
    begin "a copy whose checksum for this build is $1 downloads nothing"
    fill "$here_url/release"
    change_checksum SHA256_AARCH64_APPLE_DARWIN "$2"
    grep -qF "    SHA256_AARCH64_APPLE_DARWIN='$2'" "$copy" || flunk 'the test did not change the line'
    install
    expect_refusal
    expect_said 'install.sh: this copy does not hold the SHA-256 of the four binaries of its release'
    expect_requests ''
    finish
}

# cuts UNIT FIRST LAST: pipes the copy into the shell once for every cut
# from FIRST to LAST lines or bytes (UNIT is -n or -c), where there is no
# terminal. The whole script says there that it found no terminal. A cut
# one must not get that far: it must not start, or must see that it is cut.
cuts() {
    : > "$dir/cuts"
    count=$2
    while [ "$count" -le "$3" ]; do
        head "$1" "$count" "$copy" > "$dir/cut"
        printf '== cut after %s (head %s)\n' "$count" "$1" >> "$dir/cuts"
        run_more "$dir/cuts" "$shell_path" < "$dir/cut"
        count=$((count + 1))
    done
    rm -f "$dir/cut"
    ran=$(awk '
        /^== cut after/ { cut = $0 }
        /install\.sh: there is no terminal/ { print cut }
    ' "$dir/cuts")
    [ -z "$ran" ] || flunk "the script ran: $ran"
    expect_no_init
}

shell_tests() {
    shell_name=$1
    shell_path=$2

    begin 'the shell reads the script without a complaint'
    run "$shell_path" -n "$script"
    expect_code 0
    [ ! -s "$dir/out" ] || flunk 'it complained'
    finish

    # --- the place ---

    begin 'the script as it is in the repository names no release, and says so'
    copy=$script
    tool_path=$path_fake_curl
    install
    expect_refusal
    expect_said 'install.sh: this copy names no release to download from'
    [ ! -e "$dir/curl" ] || flunk 'curl was called'
    finish

    bad_place "http://localhost:$port/release" 'is not https'
    bad_place 'http://releases.example.invalid/v1' 'is not https'
    bad_place "http://127.0.0.1.example.invalid:$port/release" 'is not https'
    bad_place "http://127.0.0.1:${port}x/release" 'is not https'
    bad_place 'http://127.0.0.1:/release' 'is not https'
    bad_place 'http://127.0.0.2/release' 'is not https'
    bad_place "http://127.0.0.1:$port@releases.example.invalid/v1" 'a character that does not belong'
    bad_place 'https://user@releases.example.invalid/v1' 'a character that does not belong'
    bad_place 'https://releases.example.invalid/v1?x=1' 'a character that does not belong'
    bad_place 'https://releases.example.invalid/v 1' 'a character that does not belong'
    bad_place 'ftp://127.0.0.1/release' 'is not https'
    bad_place "file://$www/release" 'is not https'
    bad_place "127.0.0.1:$port/release" 'is not https'
    bad_place 'https://' 'names no host'
    bad_place 'https:///v1' 'names no host'

    begin 'an https place is asked over https only, and nothing in a curl configuration is read'
    tool_path=$path_fake_curl
    fill 'https://releases.example.invalid/v1/'
    install
    expect_install aarch64-apple-darwin release
    expect_requests ''
    # A download ends by itself when fewer than 1024 bytes a second came
    # for 30 seconds, and when it took longer than the time it is given.
    # SHA256SUMS may hold 64 KiB and take five minutes, the binary 256 MiB
    # and an hour.
    expected="curl -q --proto =https --proto-redir =https --tlsv1.2 --fail --silent --show-error --location --connect-timeout 30 --speed-limit 1024 --speed-time 30"
    first=$(sed -n 1p "$dir/curl" 2>/dev/null)
    second=$(sed -n 2p "$dir/curl" 2>/dev/null)
    case "$first" in
        "$expected --max-time 300 --max-filesize 65536 --output "*/SHA256SUMS' https://releases.example.invalid/v1/SHA256SUMS') ;;
        *) flunk "the first call of curl was: $first" ;;
    esac
    case "$second" in
        "$expected --max-time 3600 --max-filesize 268435456 --output "*/handoff' https://releases.example.invalid/v1/handoff-aarch64-apple-darwin') ;;
        *) flunk "the second call of curl was: $second" ;;
    esac
    [ "$(($(wc -l < "$dir/curl")))" -eq 2 ] || flunk 'curl was not called exactly twice'
    expect_not_said 'test copy'
    finish

    begin 'a copy that downloads from 127.0.0.1 over plain http says so'
    fill "$here_url/release"
    install
    expect_install aarch64-apple-darwin release
    expect_said "install.sh: this is a test copy. It downloads over plain http from 127.0.0.1:$port"
    finish

    begin 'nothing in the environment moves the place'
    other_hash=$(sed -n 's/  handoff-aarch64-apple-darwin$//p' "$www/other/SHA256SUMS")
    fill "$here_url/release"
    # The name of the line the release fills in, names somebody might
    # guess, and every name the script uses for itself.
    run "$env" "RELEASE_BASE_URL=$here_url/other" "HANDOFF_RELEASE_BASE_URL=$here_url/other" \
        "HANDOFF_INSTALL_URL=$here_url/other" "base=$here_url/other" 'scheme=http' \
        "authority=127.0.0.1:$dead_port" 'target=x86_64-unknown-linux-musl' \
        'file=handoff-x86_64-unknown-linux-musl' 'expected=0' 'actual=0' \
        "SHA256_AARCH64_APPLE_DARWIN=$other_hash" "pinned=$other_hash" \
        "work=$dir/home" 'answers=stdin' 'os=Linux' 'machine=x86_64' \
        "$python" -B "$here/terminal.py" --when 'Handle: ' --send 'ada\n' -- "$shell_path" "$copy"
    expect_install aarch64-apple-darwin release
    expect_requests 'GET /release/SHA256SUMS GET /release/handoff-aarch64-apple-darwin'
    [ -d "$dir/home" ] || flunk 'the folder named by a variable of the environment was removed'
    finish

    begin 'what the person has in the environment reaches init'
    fill "$here_url/release"
    run "$env" 'HANDOFF_HUB=https://hub.example.invalid' \
        "$python" -B "$here/terminal.py" --when 'Handle: ' --send 'ada\n' -- "$shell_path" "$copy"
    expect_install aarch64-apple-darwin release
    expect_record 'hub=https://hub.example.invalid'
    finish

    begin 'a redirect to plain http is not followed'
    fill "$here_url/redirect/release"
    install
    expect_refusal
    expect_said 'install.sh: could not download'
    expect_requests 'GET /redirect/release/SHA256SUMS'
    finish

    if [ "$tls" = yes ]; then
        begin 'over https, from a server the machine trusts: the install works, and is no test copy'
        fill "$tls_url/release"
        install_trusting
        expect_install aarch64-apple-darwin release
        expect_requests 'GET /release/SHA256SUMS GET /release/handoff-aarch64-apple-darwin'
        expect_not_said 'test copy'
        finish

        begin 'over https, from a server whose certificate the machine does not trust: nothing is installed'
        fill "$tls_url/release"
        install
        expect_refusal
        expect_said "install.sh: could not download $tls_url/release/SHA256SUMS"
        expect_requests ''
        finish

        begin 'over https, a redirect to https is followed'
        fill "$tls_url/redirect-https/release"
        install_trusting
        expect_install aarch64-apple-darwin release
        expect_requests 'GET /redirect-https/release/SHA256SUMS GET /release/SHA256SUMS GET /redirect-https/release/handoff-aarch64-apple-darwin GET /release/handoff-aarch64-apple-darwin'
        finish

        begin 'over https, a redirect to plain http is not followed'
        fill "$tls_url/redirect/release"
        install_trusting
        expect_refusal
        expect_said "install.sh: could not download $tls_url/redirect/release/SHA256SUMS"
        expect_requests 'GET /redirect/release/SHA256SUMS'
        finish
    else
        skip 'the four tests over https' "$tls_why"
    fi

    # --- the platform ---

    platform Darwin arm64 '' aarch64-apple-darwin
    platform Darwin x86_64 '' x86_64-apple-darwin
    platform Darwin x86_64 1 aarch64-apple-darwin
    platform Linux x86_64 '' x86_64-unknown-linux-musl
    platform Linux amd64 '' x86_64-unknown-linux-musl
    platform Linux aarch64 '' aarch64-unknown-linux-musl
    platform Linux arm64 '' aarch64-unknown-linux-musl

    no_build Linux riscv64 'install.sh: there is no handoff build for Linux on riscv64'
    no_build Linux armv7l 'install.sh: there is no handoff build for Linux on armv7l'
    no_build Linux i686 'install.sh: there is no handoff build for Linux on i686'
    no_build Darwin ppc 'install.sh: there is no handoff build for Darwin on ppc'
    no_build FreeBSD amd64 'install.sh: there is no handoff build for FreeBSD on amd64'
    # Section 9: Windows is not supported in v1, and no installer installs
    # anything there. The script does not send a person to the npm package,
    # which installs nothing on Windows either.
    no_build MINGW64_NT-10.0-19045 x86_64 'install.sh: this script is for macOS and Linux. Windows is not supported in v1 of handoff: no release holds a Windows binary. Nothing was downloaded or installed.'
    no_build MSYS_NT-10.0-19045 x86_64 'Windows is not supported in v1 of handoff'
    no_build CYGWIN_NT-10.0-19045 x86_64 'Windows is not supported in v1 of handoff'

    # --- the checksums inside the copy ---

    begin 'the binary and SHA256SUMS at the address were changed together: refused, and the binary is not asked for'
    # The release made the files of `release`. The address serves another
    # binary, with a SHA256SUMS that matches it.
    fill "$here_url/other"
    install
    expect_refusal
    expect_said "install.sh: SHA256SUMS at $here_url/other gives another SHA-256 for handoff-aarch64-apple-darwin than this copy of install.sh holds"
    expect_not_said 'The checksum of handoff-aarch64-apple-darwin matches'
    expect_requests 'GET /other/SHA256SUMS'
    finish

    begin 'a copy that names a release and holds no checksum downloads nothing'
    fill_place "$here_url/release"
    install
    expect_refusal
    expect_said 'install.sh: this copy does not hold the SHA-256 of the four binaries of its release'
    expect_requests ''
    finish

    begin 'nothing in the environment gives a copy its checksums'
    fill_place "$here_url/release"
    release_hash=$(sed -n 's/  handoff-aarch64-apple-darwin$//p' "$www/release/SHA256SUMS")
    run "$env" "SHA256_AARCH64_APPLE_DARWIN=$release_hash" "SHA256_X86_64_APPLE_DARWIN=$release_hash" \
        "SHA256_X86_64_UNKNOWN_LINUX_MUSL=$release_hash" "SHA256_AARCH64_UNKNOWN_LINUX_MUSL=$release_hash" \
        "pinned=$release_hash" "expected=$release_hash" \
        "$python" -B "$here/terminal.py" --when 'Handle: ' --send 'ada\n' -- "$shell_path" "$copy"
    expect_refusal
    expect_said 'install.sh: this copy does not hold the SHA-256 of the four binaries of its release'
    expect_requests ''
    finish

    begin 'a copy that lacks the checksum of another build downloads nothing'
    fill "$here_url/release"
    change_checksum SHA256_X86_64_UNKNOWN_LINUX_MUSL ''
    install
    expect_refusal
    expect_said 'install.sh: this copy does not hold the SHA-256 of the four binaries of its release'
    expect_requests ''
    finish

    bad_checksum 'one digit short' "${zeros%0}"
    bad_checksum 'one digit long' "${zeros}0"
    bad_checksum 'in capital letters' 'ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789'
    bad_checksum 'no hex number' "${zeros%0}g"
    bad_checksum 'a command' '$(: > run-5)'
    bad_checksum 'another command' '`: > run-6`'

    # --- the checksum ---

    begin 'a wrong checksum: the file is refused and never run'
    fill "$here_url/wrong-sum" other
    install
    expect_refusal
    expect_said "install.sh: the downloaded handoff-aarch64-apple-darwin does not match the release's checksum"
    expect_requests 'GET /wrong-sum/SHA256SUMS GET /wrong-sum/handoff-aarch64-apple-darwin'
    finish

    begin 'no checksum line for the file: nothing is installed, and the file is not even asked for'
    fill "$here_url/no-line" no-line
    install
    expect_refusal
    expect_said 'install.sh: SHA256SUMS of the release has no line for handoff-aarch64-apple-darwin'
    expect_requests 'GET /no-line/SHA256SUMS'
    finish

    begin 'a file that is shorter than the one the release made is refused'
    fill "$here_url/truncated" truncated
    install
    expect_refusal
    expect_said "install.sh: the downloaded handoff-aarch64-apple-darwin does not match the release's checksum"
    finish

    begin 'a download of the binary that is cut short is refused'
    fill "$here_url/short-binary/release"
    install
    expect_refusal
    expect_said "install.sh: could not download $here_url/short-binary/release/handoff-aarch64-apple-darwin"
    expect_requests 'GET /short-binary/release/SHA256SUMS GET /short-binary/release/handoff-aarch64-apple-darwin'
    finish

    begin 'a download of SHA256SUMS that is cut short is refused'
    fill "$here_url/short-sums/release"
    install
    expect_refusal
    expect_said "install.sh: could not download $here_url/short-sums/release/SHA256SUMS"
    expect_requests 'GET /short-sums/release/SHA256SUMS'
    finish

    begin 'two checksum lines for the file that disagree: nothing is installed'
    fill "$here_url/conflict" conflict
    install
    expect_refusal
    expect_said 'install.sh: SHA256SUMS of the release has two different lines for handoff-aarch64-apple-darwin'
    expect_requests 'GET /conflict/SHA256SUMS'
    finish

    begin 'a checksum line that holds no SHA-256: nothing is installed'
    fill "$here_url/not-a-hash" not-a-hash
    install
    expect_refusal
    expect_said 'install.sh: the line for handoff-aarch64-apple-darwin in SHA256SUMS of the release holds no SHA-256'
    expect_requests 'GET /not-a-hash/SHA256SUMS'
    finish

    begin 'the line form with a star before the name is read'
    fill "$here_url/star" star
    install
    expect_install aarch64-apple-darwin star
    finish

    begin 'SHA256SUMS with CRLF line endings is read'
    fill "$here_url/crlf" crlf
    install
    expect_install aarch64-apple-darwin crlf
    finish

    begin 'lines of SHA256SUMS that read as commands are not run'
    fill "$here_url/commands" commands
    install
    expect_install aarch64-apple-darwin commands
    finish

    begin 'a checksum line that holds a command and no SHA-256: nothing is run or installed'
    fill "$here_url/command-for-hash" command-for-hash
    install
    expect_refusal
    expect_said 'install.sh: the line for handoff-aarch64-apple-darwin in SHA256SUMS of the release holds no SHA-256'
    expect_requests 'GET /command-for-hash/SHA256SUMS'
    finish

    begin 'a file the release does not have: nothing is installed'
    mkdir -p "$www/one-missing"
    cp "$www/release/SHA256SUMS" "$www/one-missing/SHA256SUMS"
    fill "$here_url/one-missing"
    install
    expect_refusal
    expect_said "install.sh: could not download $here_url/one-missing/handoff-aarch64-apple-darwin"
    finish

    begin 'a server that is down: nothing is installed'
    fill "http://127.0.0.1:$dead_port/release"
    install
    expect_refusal
    expect_said "install.sh: could not download http://127.0.0.1:$dead_port/release/SHA256SUMS"
    finish

    # --- a file that is too large ---

    begin 'a SHA256SUMS far larger than the one of a release is refused, and the binary is not asked for'
    fill "$here_url/long-line" long-line
    install_within 120
    expect_refusal
    expect_said "install.sh: could not download $here_url/long-line/SHA256SUMS"
    expect_requests 'GET /long-line/SHA256SUMS'
    finish

    begin 'a SHA256SUMS that is too large, from a server that does not say how long the file is, is refused'
    fill "$here_url/no-length/many-lines" many-lines
    install_within 120
    expect_refusal
    # A curl from 8.4.0 on stops such a download itself. With an older one
    # the script measures what arrived.
    if ! grep -qF "install.sh: could not download $here_url/no-length/many-lines/SHA256SUMS" "$dir/out" &&
        ! grep -qF 'install.sh: the downloaded SHA256SUMS holds' "$dir/out"; then
        flunk 'it did not say that the download failed or was too large'
    fi
    expect_requests 'GET /no-length/many-lines/SHA256SUMS'
    finish

    begin 'when curl lets a SHA256SUMS through that is too large, the script measures it and refuses'
    tool_path=$path_fake_curl
    curl_files=$www/many-lines
    fill 'https://releases.example.invalid/v1' many-lines
    install
    expect_refusal
    expect_said 'install.sh: the downloaded SHA256SUMS holds'
    expect_said 'and no SHA256SUMS of a release holds more than 65536'
    [ "$(($(wc -l < "$dir/curl")))" -eq 1 ] || flunk 'curl was not called exactly once'
    finish

    begin 'a long line in a SHA256SUMS that is not too large is passed over'
    fill "$here_url/long-line-within" long-line-within
    install_within 120
    expect_install aarch64-apple-darwin long-line-within
    expect_requests 'GET /long-line-within/SHA256SUMS GET /long-line-within/handoff-aarch64-apple-darwin'
    finish

    begin 'a binary announced as larger than any binary of a release is refused'
    fill "$here_url/huge-binary/release"
    install_within 120
    expect_refusal
    expect_said "install.sh: could not download $here_url/huge-binary/release/handoff-aarch64-apple-darwin"
    expect_requests 'GET /huge-binary/release/SHA256SUMS GET /huge-binary/release/handoff-aarch64-apple-darwin'
    finish

    begin 'when curl lets a binary through that is too large, the script measures it and refuses'
    tool_path=$path_huge_curl
    fill 'https://releases.example.invalid/v1'
    install
    expect_refusal
    expect_said 'install.sh: the downloaded handoff-aarch64-apple-darwin holds 268435457 bytes'
    expect_said 'and no handoff-aarch64-apple-darwin of a release holds more than 268435456'
    finish

    # --- the commands of the machine ---

    begin 'no sha256sum and no shasum: nothing is downloaded'
    tool_path=$path_no_hash
    fill "$here_url/release"
    install
    expect_refusal
    expect_said 'install.sh: sha256sum or shasum is needed to check the download, and neither was found'
    expect_requests ''
    finish

    begin 'no curl: nothing is downloaded'
    tool_path=$path_no_curl
    fill "$here_url/release"
    install
    expect_refusal
    expect_said 'install.sh: curl is needed to download handoff, and it was not found'
    expect_requests ''
    finish

    begin 'no mktemp: nothing is downloaded'
    tool_path=$path_no_mktemp
    fill "$here_url/release"
    install
    expect_refusal
    expect_said 'install.sh: mktemp is needed, and it was not found'
    expect_requests ''
    finish

    if [ "$have_sha256sum" = yes ]; then
        begin 'with sha256sum alone the checksum is checked'
        tool_path="$tools/base:$tools/curl:$tools/sha256sum"
        fill "$here_url/release"
        install
        expect_install aarch64-apple-darwin release
        finish
        begin 'with sha256sum alone a wrong checksum is refused'
        tool_path="$tools/base:$tools/curl:$tools/sha256sum"
        fill "$here_url/wrong-sum" other
        install
        expect_refusal
        expect_said 'does not match'
        finish
    else
        skip 'with sha256sum alone' 'this machine has no sha256sum'
    fi

    if [ "$have_shasum" = yes ]; then
        begin 'with shasum alone the checksum is checked'
        tool_path="$tools/base:$tools/curl:$tools/shasum"
        fill "$here_url/release"
        install
        expect_install aarch64-apple-darwin release
        finish
        begin 'with shasum alone a wrong checksum is refused'
        tool_path="$tools/base:$tools/curl:$tools/shasum"
        fill "$here_url/wrong-sum" other
        install
        expect_refusal
        expect_said 'does not match'
        finish
    else
        skip 'with shasum alone' 'this machine has no shasum'
    fi

    # --- the terminal ---

    begin 'piped into the shell at a terminal: init asks at the terminal, not in the pipe'
    fill "$here_url/release"
    install_piped
    expect_install aarch64-apple-darwin release
    expect_requests 'GET /release/SHA256SUMS GET /release/handoff-aarch64-apple-darwin'
    finish

    begin 'standard output is not a terminal: one line, and nothing is downloaded'
    fill "$here_url/release"
    # A controlling terminal is there, as it is for a tool an agent runs,
    # but what the script writes goes to a file.
    run "$python" -B "$here/terminal.py" -- \
        /bin/sh -c '"$1" "$2" > "$3" 2>&1' sh "$shell_path" "$copy" "$dir/said"
    mv "$dir/said" "$dir/out"
    expect_refusal
    expect_said 'install.sh: there is no terminal here'
    expect_said 'Run this same command in a terminal'
    expect_one_line
    expect_requests ''
    finish

    begin 'no terminal at all: one line, and nothing is downloaded'
    fill "$here_url/release"
    run "$shell_path" "$copy" < /dev/null
    expect_refusal
    expect_said 'install.sh: there is no terminal here'
    expect_one_line
    expect_requests ''
    finish

    begin 'piped into the shell with no terminal at all: one line, and nothing is downloaded'
    fill "$here_url/release"
    run "$shell_path" < "$copy"
    expect_refusal
    expect_said 'install.sh: there is no terminal here'
    expect_one_line
    expect_requests ''
    finish

    begin 'output on a terminal but no terminal to ask at: one line, and nothing is downloaded'
    fill "$here_url/release"
    run "$python" -B "$here/terminal.py" --no-controlling-terminal -- "$shell_path" "$copy"
    expect_refusal
    expect_said 'install.sh: there is no terminal here'
    expect_one_line
    expect_requests ''
    finish

    # --- running init ---

    begin 'a temporary folder with spaces and a star in its name: nothing is left, there or elsewhere'
    tmp="$dir/tmp/two words and a * star"
    mkdir -p "$tmp"
    # A file that a star outside quotes would name.
    : > "$dir/cwd/kept"
    fill "$here_url/release"
    install
    [ -f "$dir/cwd/kept" ] || flunk 'a file in the working directory was removed'
    rm -f "$dir/cwd/kept"
    rmdir "$tmp" 2>/dev/null || flunk "it left in the temporary folder: $(ls -A "$tmp" 2>&1)"
    expect_install aarch64-apple-darwin release
    finish

    begin 'the exit status of init is the exit status of the script'
    standin_exit=7
    fill "$here_url/release"
    install
    expect_code 7
    expect_record 'arguments=init'
    expect_nothing_left
    finish

    begin 'a file that cannot be started: the script says so and leaves nothing'
    fill "$here_url/cannot-run" cannot-run
    install
    case "$code" in
        126 | 127) ;;
        *) flunk "the exit status was $code, not 126 or 127" ;;
    esac
    expect_said 'install.sh: the downloaded handoff could not be started'
    expect_nothing_left
    finish

    begin 'Ctrl-C while init asks: the temporary folder is removed'
    fill "$here_url/release"
    run "$python" -B "$here/terminal.py" --when 'Handle: ' --send '\x03' -- "$shell_path" "$copy"
    expect_code 130
    expect_record 'arguments=init'
    expect_nothing_left
    finish

    begin 'the script takes no arguments'
    fill "$here_url/release"
    install --handle ada
    expect_refusal
    expect_said 'install.sh: this script takes no arguments'
    expect_requests ''
    finish

    # --- a copy that arrives cut short ---

    fill "$here_url/release"
    lines=$(($(wc -l < "$copy")))
    bytes=$(($(wc -c < "$copy")))
    last_line=$(($(tail -n 1 "$copy" | wc -c)))
    # The line that opens the one function, and the bytes before it.
    opening=$(grep -n '^_handoff_install() {$' "$copy")
    opening=${opening%%:*}
    before_opening=$(($(head -n "$((opening - 1))" "$copy" | wc -c)))

    begin 'cut after any line, the script does nothing'
    cuts -n 1 "$((lines - 1))"
    expect_nothing_left
    expect_requests ''
    # The test can fail: the whole script, run the same way, gets as far
    # as looking for a terminal.
    run "$shell_path" < "$copy"
    expect_said 'install.sh: there is no terminal here'
    finish

    begin 'cut anywhere in the line that opens its function, the script does nothing'
    # The line is 20 characters long.
    [ "$(sed -n "${opening}p" "$copy")" = '_handoff_install() {' ] || flunk 'the test did not find the line'
    cuts -c "$((before_opening + 1))" "$((before_opening + 20))"
    expect_nothing_left
    expect_requests ''
    finish

    begin 'cut at every tenth line, at a terminal where the whole script installs, it does nothing'
    count=10
    while [ "$count" -lt "$lines" ]; do
        head -n "$count" "$copy" > "$dir/cut"
        install_piped "$dir/cut"
        expect_no_init
        expect_not_said 'Downloading'
        count=$((count + 10))
    done
    rm -f "$dir/cut"
    expect_nothing_left
    expect_requests ''
    finish

    begin 'cut anywhere in its last line, at a terminal, the script does nothing'
    # Every cut but the one that only loses the newline at the very end.
    count=$((bytes - last_line + 1))
    while [ "$count" -lt "$((bytes - 1))" ]; do
        head -c "$count" "$copy" > "$dir/cut"
        install_piped "$dir/cut"
        expect_no_init
        expect_not_said 'Downloading'
        [ "$code" -ne 0 ] || flunk "cut after $count bytes: the exit status was 0"
        count=$((count + 1))
    done
    # Cut after the name of the function, the script knows that it is cut.
    head -c "$((bytes - last_line + 16))" "$copy" > "$dir/cut"
    [ "$(tail -n 1 "$dir/cut")" = '_handoff_install' ] || flunk 'the test did not cut after the name of the function'
    install_piped "$dir/cut"
    expect_code 1
    expect_said 'install.sh: this copy of install.sh is cut short'
    rm -f "$dir/cut"
    expect_nothing_left
    expect_requests ''
    finish

    if [ "${INSTALL_TEST_EVERY_BYTE:-}" = 1 ]; then
        begin 'cut after any byte, the script does nothing'
        # Every cut but the one that only loses the newline at the very end.
        cuts -c 1 "$((bytes - 2))"
        expect_nothing_left
        expect_requests ''
        finish
    fi
}

# Tests that wait until curl gives up a download that stalls, about half a
# minute each. What ends such a download is curl and not the shell, and the
# script treats every failed download alike, so they run under one shell.
waiting_tests() {
    begin 'a server that never answers: the script gives up by itself'
    fill "$here_url/silent-sums/release"
    install_within 120
    expect_refusal
    expect_said "install.sh: could not download $here_url/silent-sums/release/SHA256SUMS"
    expect_requests 'GET /silent-sums/release/SHA256SUMS'
    finish

    begin 'a binary that arrives one byte each second: the script gives up by itself'
    fill "$here_url/slow-binary/release"
    install_within 120
    expect_refusal
    expect_said "install.sh: could not download $here_url/slow-binary/release/handoff-aarch64-apple-darwin"
    expect_requests 'GET /slow-binary/release/SHA256SUMS GET /slow-binary/release/handoff-aarch64-apple-darwin'
    finish
}

# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------

static_tests

if [ "$#" -eq 0 ]; then
    set -- /bin/sh
    if command -v dash > /dev/null 2>&1; then
        set -- "$@" dash
    else
        printf 'skipped every test under dash: this machine has no dash\n'
    fi
fi

waited=no
for shell in "$@"; do
    found=$(command -v "$shell") || stop "there is no shell $shell"
    shell_tests "$shell" "$found"
    if [ "$waited" = no ]; then
        waiting_tests
        waited=yes
    fi
done

if [ "$skipped" -gt 0 ]; then
    printf '%s tests, %s failed, %s skipped\n' "$tests" "$failures" "$skipped"
else
    printf '%s tests, %s failed\n' "$tests" "$failures"
fi
[ "$failures" -eq 0 ]
