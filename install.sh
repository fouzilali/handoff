#!/bin/sh
# install.sh: installs handoff on macOS and Linux, for a machine without
# Node (specification section 9, Install).
#
#   curl -fsSL <where this file is served> | HANDOFF_HUB=<the hub> sh
#
# It finds the platform, downloads the release's SHA256SUMS file and that
# platform's binary, checks both against the SHA-256 this copy holds for the
# binary, and only then runs `handoff init`. `init` puts the binary at its
# fixed path, bin/handoff in the handoff folder, and sets this device up.
# `init` runs only at a terminal, and takes the hub from HANDOFF_HUB
# (section 9, Commands).
#
# A release makes its copy of this file by filling in five lines, and it
# changes nothing else: the place its files are downloaded from, and the
# SHA-256 of each of its four binaries for macOS and Linux. The lines are
# the first of the function below. The file in the repository has them
# empty, and installs nothing.
#
# What this script holds to:
#   - It downloads over https only, and only from the one place the release
#     filled in. No argument and nothing in the environment changes that
#     place.
#   - It runs only a binary whose SHA-256 is the one the release filled in
#     for it. The checksum comes with the script, as the npm wrapper's comes
#     with its package, so a binary that was changed at the download place
#     is refused also when SHA256SUMS there was changed to match it.
#   - It runs nothing it downloaded before the checksum matched, and it
#     never gives downloaded text to the shell to run.
#   - It writes only into a temporary folder, and removes that folder again.
#     Everything else is written by `handoff init`.
#   - It never asks for root.
#   - All of it is one function, called on the last line, so a copy that
#     arrives cut short does nothing.
#
# It is plain POSIX sh. It needs curl, mktemp, and sha256sum or shasum.

_handoff_install() {
    # The one place this release's files are downloaded from. The binaries,
    # named handoff-<target triple>, and SHA256SUMS are directly under it.
    # The release fills in the line below.
    RELEASE_BASE_URL=''

    # The SHA-256 of each of the release's four binaries for macOS and
    # Linux, as SHA256SUMS of the release has it: 64 hex digits in small
    # letters. The release fills in these four lines as well, and no other
    # line of this file.
    SHA256_AARCH64_APPLE_DARWIN=''
    SHA256_X86_64_APPLE_DARWIN=''
    SHA256_X86_64_UNKNOWN_LINUX_MUSL=''
    SHA256_AARCH64_UNKNOWN_LINUX_MUSL=''

    set -u
    work=''

    # Says why nothing was installed, and stops.
    fail() {
        printf 'install.sh: %s\n' "$1" >&2
        exit 1
    }

    # Removes the temporary folder, when there is one.
    remove_work() {
        if [ -n "$work" ]; then
            rm -rf -- "$work"
            work=''
        fi
    }

    # True when this machine has the command "$1".
    has() {
        command -v "$1" > /dev/null 2>&1
    }

    # True when "$1" is a SHA-256 as sha256sum writes it: 64 hex digits in
    # small letters.
    is_hash() {
        [ "${#1}" -eq 64 ] || return 1
        case "$1" in
            *[!0123456789abcdef]*) return 1 ;;
        esac
        return 0
    }

    # Checks the place the release filled in, and sets `base` to it and
    # `scheme` to its scheme. The place must be an https address.
    #
    # One other form is taken, for the tests of this script: plain http to
    # 127.0.0.1, written as that number. Such a copy says what it is before
    # it downloads anything, so it can never pass for a release.
    check_place() {
        case "$RELEASE_BASE_URL" in
            '')
                fail 'this copy names no release to download from. Take install.sh from a handoff release.'
                ;;
            *[!abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._~/:%+-]*)
                fail 'the release address in this copy has a character that does not belong in one. Nothing was downloaded.'
                ;;
        esac
        case "$RELEASE_BASE_URL" in
            https://*)
                scheme='https'
                authority=${RELEASE_BASE_URL#https://}
                authority=${authority%%/*}
                [ -n "$authority" ] ||
                    fail 'the release address in this copy names no host. Nothing was downloaded.'
                ;;
            http://*)
                scheme='http'
                authority=${RELEASE_BASE_URL#http://}
                authority=${authority%%/*}
                this_machine='no'
                case "$authority" in
                    127.0.0.1)
                        this_machine='yes'
                        ;;
                    127.0.0.1:*)
                        port=${authority#127.0.0.1:}
                        case "$port" in
                            '' | *[!0123456789]*) ;;
                            *) this_machine='yes' ;;
                        esac
                        ;;
                esac
                [ "$this_machine" = 'yes' ] ||
                    fail 'the release address in this copy is not https. Nothing was downloaded.'
                ;;
            *)
                fail 'the release address in this copy is not https. Nothing was downloaded.'
                ;;
        esac
        base=${RELEASE_BASE_URL%/}
    }

    # Checks that the release filled in all four checksums. A copy without
    # them could check a download only against what the download place says
    # about itself, so it downloads nothing.
    check_checksums() {
        for value in "$SHA256_AARCH64_APPLE_DARWIN" "$SHA256_X86_64_APPLE_DARWIN" \
            "$SHA256_X86_64_UNKNOWN_LINUX_MUSL" "$SHA256_AARCH64_UNKNOWN_LINUX_MUSL"; do
            is_hash "$value" ||
                fail 'this copy does not hold the SHA-256 of the four binaries of its release. Take install.sh from a handoff release. Nothing was downloaded.'
        done
    }

    # Finds where `handoff init` reads its answers, and sets `answers` to
    # `stdin` or `tty`.
    #
    # `init` refuses to run unless its standard input and its standard
    # output are both a terminal (section 9, `init`). When this script is
    # piped into the shell, standard input is the pipe that carries the
    # script, so `init` is given the terminal itself, /dev/tty, to read.
    # Standard output is never changed: when it is not a terminal, nobody is
    # there to read the questions, and the script stops before it downloads
    # anything.
    find_terminal() {
        answers=''
        if [ -t 1 ]; then
            if [ -t 0 ]; then
                answers='stdin'
            elif ([ -t 0 ] < /dev/tty) 2> /dev/null; then
                answers='tty'
            fi
        fi
        [ -n "$answers" ] ||
            fail 'there is no terminal here, and handoff init asks its questions at one. Run this same command in a terminal. Nothing was downloaded or installed.'
    }

    # Sets `target` to the target triple of the release build for this
    # machine, and `pinned` to the SHA-256 this copy holds for that build.
    # Section 9 names four builds, for macOS and Linux. Windows is not
    # supported in v1, and no release holds a Windows binary.
    find_target() {
        os=$(uname -s) || fail 'could not find out which system this is: uname failed.'
        machine=$(uname -m) || fail 'could not find out which processor this is: uname failed.'
        target=''
        pinned=''
        case "$os" in
            Darwin)
                case "$machine" in
                    arm64 | aarch64)
                        target='aarch64-apple-darwin'
                        ;;
                    x86_64)
                        # A shell that runs under Rosetta on Apple silicon
                        # says x86_64. sysctl says what the machine is, and
                        # an Intel Mac does not know this name.
                        if [ "$(sysctl -n hw.optional.arm64 2> /dev/null)" = '1' ]; then
                            target='aarch64-apple-darwin'
                        else
                            target='x86_64-apple-darwin'
                        fi
                        ;;
                esac
                ;;
            Linux)
                case "$machine" in
                    x86_64 | amd64) target='x86_64-unknown-linux-musl' ;;
                    aarch64 | arm64) target='aarch64-unknown-linux-musl' ;;
                esac
                ;;
            MINGW* | MSYS* | CYGWIN*)
                fail 'this script is for macOS and Linux. Windows is not supported in v1 of handoff: no release holds a Windows binary. Nothing was downloaded or installed.'
                ;;
        esac
        [ -n "$target" ] ||
            fail "there is no handoff build for $os on $machine. The builds are for macOS and Linux, on x86-64 and ARM64."
        case "$target" in
            aarch64-apple-darwin) pinned=$SHA256_AARCH64_APPLE_DARWIN ;;
            x86_64-apple-darwin) pinned=$SHA256_X86_64_APPLE_DARWIN ;;
            x86_64-unknown-linux-musl) pinned=$SHA256_X86_64_UNKNOWN_LINUX_MUSL ;;
            aarch64-unknown-linux-musl) pinned=$SHA256_AARCH64_UNKNOWN_LINUX_MUSL ;;
        esac
        is_hash "$pinned" ||
            fail "this copy does not hold the SHA-256 of the build $target. Nothing was downloaded."
    }

    # Downloads the release's file "$1" into the temporary folder as "$2".
    # The file may hold at most "$3" bytes, and the whole download may take
    # at most "$4" seconds.
    #
    # curl may use only the scheme checked above, and follows a redirect
    # only to https. It does not read its configuration file (-q, which must
    # come first), so nothing there can switch a check off. It fails on an
    # error answer, and on a transfer that ends before its announced length.
    #
    # A download that stalls ends by itself: curl gives up when fewer than
    # 1024 bytes a second arrived for 30 seconds, and when the time is up.
    # curl also gives up a file that is larger than the limit. A curl older
    # than 8.4.0 does that only when the server says the length beforehand,
    # so what arrived is measured here as well.
    download() {
        curl -q --proto "=$scheme" --proto-redir '=https' --tlsv1.2 \
            --fail --silent --show-error --location --connect-timeout 30 \
            --speed-limit 1024 --speed-time 30 --max-time "$4" --max-filesize "$3" \
            --output "$work/$2" "$base/$1" < /dev/null ||
            fail "could not download $base/$1. Nothing was installed."
        size=$(wc -c < "$work/$2") || size=''
        # Some systems write spaces before the number.
        size=${size##*[!0123456789]}
        [ -n "$size" ] ||
            fail "could not measure the downloaded $1. Nothing was installed."
        [ "$size" -le "$3" ] ||
            fail "the downloaded $1 holds $size bytes, and no $1 of a release holds more than $3. It was removed, and nothing was installed."
    }

    # Sets `expected` to the SHA-256 that the downloaded SHA256SUMS gives
    # for the file "$1". Each line is in the format of sha256sum: the hash,
    # two spaces (or a space and a star), the file's name. The file is only
    # ever read as text.
    #
    # The line for a file is about a hundred characters long. A line of more
    # than 256 is not one, and is passed over before it is taken apart, which
    # the shell does slowly for a long line.
    find_expected() {
        expected=''
        cr=$(printf '\r')
        while IFS= read -r line || [ -n "$line" ]; do
            [ "${#line}" -le 257 ] || continue
            line=${line%"$cr"}
            [ "${#line}" -le 256 ] || continue
            hash=${line%% *}
            name=${line#"$hash"}
            case "$name" in
                "  $1" | " *$1") ;;
                *) continue ;;
            esac
            is_hash "$hash" ||
                fail "the line for $1 in SHA256SUMS of the release holds no SHA-256. Nothing was installed."
            if [ -n "$expected" ] && [ "$expected" != "$hash" ]; then
                fail "SHA256SUMS of the release has two different lines for $1. Nothing was installed."
            fi
            expected=$hash
        done < "$work/SHA256SUMS"
        [ -n "$expected" ] ||
            fail "SHA256SUMS of the release has no line for $1. Nothing was installed."
    }

    # Sets `actual` to the SHA-256 of the file "$1", computed with whichever
    # of sha256sum and shasum this machine has.
    find_actual() {
        actual=''
        if has sha256sum; then
            actual=$(sha256sum < "$1" 2> /dev/null) || actual=''
            actual=${actual%% *}
        fi
        if ! is_hash "$actual" && has shasum; then
            actual=$(shasum -a 256 < "$1" 2> /dev/null) || actual=''
            actual=${actual%% *}
        fi
        is_hash "$actual" ||
            fail 'could not compute the SHA-256 of the download with sha256sum or shasum. Nothing was installed.'
    }

    # The last line of this script passes on how many arguments the script
    # was given. A copy that lost the end of that line passes nothing.
    [ "$#" -eq 1 ] ||
        fail 'this copy of install.sh is cut short. Nothing was downloaded or installed.'
    [ "$1" = '0' ] ||
        fail 'this script takes no arguments. Nothing was downloaded or installed.'

    check_place
    check_checksums
    find_terminal
    find_target
    has curl ||
        fail 'curl is needed to download handoff, and it was not found. Nothing was installed.'
    has mktemp ||
        fail 'mktemp is needed, and it was not found. Nothing was installed.'
    has sha256sum || has shasum ||
        fail 'sha256sum or shasum is needed to check the download, and neither was found. Nothing was downloaded or installed.'

    trap remove_work EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    work=$(mktemp -d "${TMPDIR:-/tmp}/handoff-install.XXXXXX") || work=''
    if [ -z "$work" ] || [ ! -d "$work" ]; then
        work=''
        fail 'could not make a temporary folder. Nothing was installed.'
    fi

    file="handoff-$target"
    if [ "$scheme" != 'https' ]; then
        printf 'install.sh: this is a test copy. It downloads over plain http from %s, which is this machine, and not from a release.\n' "$authority" >&2
    fi
    printf 'Downloading handoff for %s from %s\n' "$target" "$base"
    # The SHA256SUMS of a release holds four lines, and may hold 64 KiB
    # here. A binary may hold 256 MiB, and take an hour.
    download SHA256SUMS SHA256SUMS 65536 300
    find_expected "$file"
    # What the download place says must be what this copy holds. When it is
    # not, the files there are not the ones this copy was made for, and the
    # binary is not asked for.
    [ "$expected" = "$pinned" ] ||
        fail "SHA256SUMS at $base gives another SHA-256 for $file than this copy of install.sh holds, so the files there are not the release this copy was made for. Nothing was installed."
    download "$file" handoff 268435456 3600
    find_actual "$work/handoff"
    [ "$actual" = "$pinned" ] ||
        fail "the downloaded $file does not match the release's checksum (expected $pinned, got $actual). It was removed, and nothing was installed."
    printf 'The checksum of %s matches.\n' "$file"
    chmod 700 "$work/handoff" ||
        fail 'could not make the download a program that can run. Nothing was installed.'

    if [ "$answers" = 'tty' ]; then
        "$work/handoff" init < /dev/tty
    else
        "$work/handoff" init
    fi
    code=$?
    case "$code" in
        126 | 127)
            printf 'install.sh: the downloaded handoff could not be started from %s. If programs may not run from that folder, set TMPDIR to a folder where they may, and run this again.\n' "$work" >&2
            ;;
    esac
    remove_work
    exit "$code"
}

_handoff_install "$#"
