#!/usr/bin/env bash
# Builds dist/NoExcuseLauncher-v<version>-x86_64.AppImage, the Linux counterpart of the setup.
# It contains the launcher and Linux builds of the shader tools of the current FG and SR releases,
# so users need no compiler. It runs on systems whose glibc is at least as new as this one's.
#
# Needs cargo, g++ with static libraries, curl and mksquashfs (squashfs-tools).
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/launcher-rs/Cargo.toml")
appdir=$root/build/linux/AppDir
image=$root/dist/NoExcuseLauncher-v$version-x86_64.AppImage
rm -rf "$root/build/linux"
mkdir -p "$appdir/usr/bin" "$root/dist"

echo "[1/3] Building the launcher..."
(cd "$root/launcher-rs" && cargo build --release --locked)
install -m755 "${CARGO_TARGET_DIR:-$root/launcher-rs/target}/release/NoExcuseLauncher" "$appdir/usr/bin/noexcuse-launcher"

# build_tools <repository> <source file>...: compiles tools of the latest release. The launcher
# uses them for every mod release that expects the same shader pack version.
build_tools() {
    local repo=$1 tag source pids=()
    shift
    local src=$root/build/linux/$repo out=$appdir/usr/lib/noexcuse-launcher/tools/$repo
    tag=$(curl -fsSL --retry 3 -o /dev/null -w '%{url_effective}' "https://github.com/versodv/$repo/releases/latest")
    tag=${tag##*/}
    echo "  $repo $tag"
    mkdir -p "$src" "$out"
    curl -fsSL --retry 3 "https://github.com/versodv/$repo/archive/refs/tags/$tag.tar.gz" | tar -xz --strip-components=1 -C "$src"
    # The same command as in linux/native_tools.rs, but static.
    for source; do
        "${CXX:-g++}" -O2 -std=c++17 -pthread -static -s -I "$root/launcher-rs/src/linux/stand_ins" \
            -I "$src/third_party/ffx_sdk" "$src/$source" -o "$out/$(basename "$source" .cpp)" &
        pids+=($!)
    done
    for pid in "${pids[@]}"; do wait "$pid"; done
    sed -n 's/^\$ShaderPackVer *= *"\([^"]*\)".*/\1/p' "$src/scripts/install_game.ps1" > "$out/shader_pack_ver.txt"
    [ -s "$out/shader_pack_ver.txt" ] || { echo "No shader pack version in $repo $tag" >&2; exit 1; }
    cp "$src/LICENSE" "$out/"
}

echo "[2/3] Building the shader tools..."
build_tools noexcuse-fg tools/{extract_4k_shaders,transpile_fp8_island,gen_rdna3_fasternet,pack_island,transpile_rdna2_swm,patch_rdna2_fast_swm,gen_rdna2_conv,gen_rdna2_fasternet,pack_rdna2}.cpp
build_tools noexcuse-sr src/fsr412_transpiler.cpp

echo "[3/3] Packing the AppImage..."
ln -s usr/bin/noexcuse-launcher "$appdir/AppRun"
cp "$root/assets/noexcuse.png" "$appdir/noexcuse-launcher.png"
ln -s noexcuse-launcher.png "$appdir/.DirIcon"
# The launcher adds itself to the menu, so AppImage managers should not do it again.
cat > "$appdir/noexcuse-launcher.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=NoExcuse Launcher
Exec=noexcuse-launcher
Icon=noexcuse-launcher
Categories=Game;
X-AppImage-Version=$version
X-AppImage-Integrate=false
EOF
runtime=$root/build/linux/runtime
curl -fsSL --retry 3 -o "$runtime" https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
echo "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  $runtime" | sha256sum -c --quiet
mksquashfs "$appdir" "$root/build/linux/app.squashfs" -root-owned -noappend -comp zstd -quiet -no-progress
cat "$runtime" "$root/build/linux/app.squashfs" > "$image"
chmod +x "$image"
echo "Built $image"
