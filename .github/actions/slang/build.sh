#!/usr/bin/env bash
# Builds slang and collects the program and its licenses.
# Usage: build.sh <output directory>
set -euo pipefail

# The source package of the Python bindings is a copy of the repository. Unlike the archives that GitHub makes
# from tags, it never changes, so its checksum can be compared.
version=12.3.0
sha256=40c6697b5b81e1a5be55639ea5283f91914f0e5cf870628cc9c2795ed4cf52c9
url="https://files.pythonhosted.org/packages/source/p/pyslang/pyslang-$version.tar.gz"

mkdir -p "$1"
output=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

curl --fail --silent --show-error --location --retry 5 --output slang.tar.gz "$url"
if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
"${sum[@]}" -c - <<< "$sha256  slang.tar.gz"
tar -xzf slang.tar.gz
source=pyslang-$version

# The program must also run on computers without a compiler or its libraries.
options=()
case $(uname -s) in
  Linux) options+=("-DCMAKE_EXE_LINKER_FLAGS=-static-libstdc++ -static-libgcc -s") ;;
  # The first version with everything that slang needs from the C++ library. The programs that come with it name the
  # same one, in tauri.conf.json and release.yml.
  Darwin) options+=(-DCMAKE_OSX_DEPLOYMENT_TARGET=13.3) ;;
  # Without that option, MSVC uses one core.
  *) options+=(-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded) && export CL=-MP ;;
esac
cmake -S "$source" -B build -DCMAKE_BUILD_TYPE=Release -DSLANG_INCLUDE_TESTS=OFF -DSLANG_USE_MIMALLOC=OFF \
  "${options[@]}"
cmake --build build --config Release --target slang_driver --parallel "$(getconf _NPROCESSORS_ONLN || echo 4)"

program=$(find build/bin -type f \( -name slang -o -name slang.exe \) | head -n 1)
cp "$program" "$output/"

licenses() {
  echo "slang $version, https://github.com/MikePopoloski/slang"
  echo
  cat "$source/LICENSE"
  for library in fmt tomlplusplus; do
    printf '\n\nThe program contains the library %s:\n\n' "$library"
    cat "build/_deps/$library-src/LICENSE"
  done
  printf '\n\nThe program contains parts of Boost:\n\n'
  cat "$source/LICENSES/BSL-1.0.txt"
}
licenses > "$output/slang-LICENSE.txt"
ls -l "$output"
