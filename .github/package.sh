#!/usr/bin/env bash
# Makes the download for one system the way a release holds it, and the way
# install.sh and install.ps1 expect it: vitals-<target>.zip (Windows) or
# vitals-<target>.tar.gz, with the program, docs, license and skills in
# a folder of the same name. Run from the top of the repository.
#
#   .github/package.sh <target> <program file> <folder for the download>
set -eu
target="$1"
program="$2"
mkdir -p "$3"
out="$(cd "$3" && pwd)"
name="vitals-$target"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$name/docs"
cp README.md LICENSE "$program" "$work/$name/"
cp docs/guide.md docs/*.svg "$work/$name/docs/"
cp -r docs/states "$work/$name/docs/"
cp -r skills "$work/$name/"
case "$program" in
    *.exe) (cd "$work" && 7z a "$out/$name.zip" "$name" > /dev/null) ;;
    *) tar -czf "$out/$name.tar.gz" -C "$work" "$name" ;;
esac
ls -l "$out"
