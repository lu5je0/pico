{
  lib,
  stdenv,
  rustPlatform,
  cargo,
  rustc,
  pkg-config,
  writeTextDir,
  fetchurl,
  unzip,
  libxcb,
  libxkbcommon,
  freetype,
  fontconfig,
  vulkan-loader,
  wayland,
  openssh,
  xdg-utils,
  makeWrapper,
  python3,
}:
let
  mac = stdenv.hostPlatform.isDarwin;
  linux = stdenv.hostPlatform.isLinux;
  # Cargo includes the absolute path of path dependencies in their unit IDs.
  # Keep GPUI in the same location in both builds, even on Darwin's random TMPDIR.
  gpui = ../third_party/gpui;
  manifest = builtins.replaceStrings [ "../third_party/gpui" ] [ "${gpui}" ] (
    builtins.readFile ./Cargo.toml
  );
  version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
  # Release bumps do not change the dependency graph.
  normalize =
    builtins.replaceStrings
      [ "name = \"pico\"\nversion = \"${version}\"" ]
      [ "name = \"pico\"\nversion = \"0.0.0\"" ];
  # Cache each registry archive by its Cargo.lock checksum, independently of
  # the dependency graph. Keep the vendor directory stable on release bumps.
  lockFileContents = normalize (builtins.readFile ./Cargo.lock);
  luaJitSrc = lib.findFirst (pkg: pkg.name == "luajit-src") (throw "Missing luajit-src in Cargo.lock")
    (builtins.fromTOML lockFileContents).package;
  vendor = (rustPlatform.importCargoLock { inherit lockFileContents; }).overrideAttrs (old: {
    # luajit-src copies luajit2 with its read-only Nix modes, then overwrites
    # .relver from luajit_relver.txt. Omit the placeholder in this crate only.
    buildCommand = old.buildCommand + ''
      crate="$out/luajit-src-${luaJitSrc.version}"
      src=$(readlink "$crate")
      unlink "$crate"
      cp -R "$src" "$crate"
      chmod u+w "$crate/luajit2"
      unlink "$crate/luajit2/.relver"
    '';
  });
  ghostty = fetchurl {
    url = "https://release.files.ghostty.org/libghostty-vt/1.1.0/ghostty-vt-1.1.0.xcframework.zip";
    sha256 = "b5f38b438b152a9814ecb17b97b8303e61a56533613034f4486af4395def236a";
  };
  common = {
    strictDeps = true;
    nativeBuildInputs = [
      cargo
      rustc
      pkg-config
    ]
    ++ lib.optionals mac [ rustPlatform.bindgenHook ];
    buildInputs = [ freetype ] ++ lib.optionals linux [
      fontconfig
      libxcb
      libxkbcommon
      vulkan-loader
      wayland
    ];
    dontConfigure = true;
    dontStrip = true;
    env = lib.optionalAttrs mac { MACOSX_DEPLOYMENT_TARGET = "13.0"; };
  };
  setup = ''
    export CARGO_HOME="$TMPDIR/cargo" CARGO_TARGET_DIR="$PWD/target"
    mkdir -p "$CARGO_HOME"
    substitute ${vendor}/.cargo/config.toml "$CARGO_HOME/config.toml" \
      --replace-fail '"cargo-vendor-dir"' '"${vendor}"'
    export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
    # Rust embeds file locations in diagnostics. Keep those paths readable
    # without making the vendor tree and GPUI sources runtime dependencies.
    export RUSTFLAGS="''${RUSTFLAGS:-} --remap-path-prefix=${vendor}=/cargo/vendor --remap-path-prefix=${gpui}=/src/gpui"
    # bindgen tracks all its flags. The stdenv output seed changes for every
    # derivation and is irrelevant to parsing the SDK headers.
    ${lib.optionalString mac ''
      export BINDGEN_EXTRA_CLANG_ARGS="$(printf '%s' "$BINDGEN_EXTRA_CLANG_ARGS" | sed -E 's/-frandom-seed=[^ ]+/-frandom-seed=pico/g')"
    ''}
  '';
  # Build the real vendored GPUI. Only the application and shared core are stubs.
  cargoArtifacts = stdenv.mkDerivation (
    common
    // {
      name = "pico-cargo-deps";
      dontUnpack = true;
      dontFixup = true;
      buildPhase = ''
        ${setup}
        mkdir -p desktop/src shared/pico-core/src shared/pico-raster/src
        cp ${../shared/pico-raster/Cargo.toml} shared/pico-raster/Cargo.toml
        touch shared/pico-raster/src/lib.rs
        cp ${../shared/pico-core/Cargo.toml} shared/pico-core/Cargo.toml
        cp ${writeTextDir "Cargo.toml" (normalize manifest)}/Cargo.toml desktop/Cargo.toml
        cp ${vendor}/Cargo.lock desktop/Cargo.lock
        echo 'fn main() {}' > desktop/src/main.rs
        echo 'fn main() {}' > desktop/build.rs
        touch shared/pico-core/src/lib.rs
        cargo build --manifest-path desktop/Cargo.toml --release --frozen
        cargo clean --manifest-path desktop/Cargo.toml --release --frozen -p pico -p pico-core -p pico-raster
      '';
      installPhase = "mv target $out";
      passthru = { inherit vendor; };
    }
  );
in
stdenv.mkDerivation (
  common
  // {
    pname = "pico";
    inherit version;
    disallowedReferences = [
      vendor
      gpui
      cargoArtifacts
    ];
    passthru = { inherit cargoArtifacts; };
    src = lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions (
        [
          ./Cargo.toml
          ./Cargo.lock
          ./build.rs
          ./native
          ./src
          ./assets
          ./packaging
          ../shared/pico-core/Cargo.toml
          ../shared/pico-core/src
          ../shared/pico-raster/Cargo.toml
          ../shared/pico-raster/src
          ../shared/clipboard.h
          ../shared/kitty_image.h
          ../shared/image_pixels.h
          ../shared/terminal_cells.h
          ../shared/terminal_metadata.h
          ../shared/multiple_cursors.h
          ../shared/assets
          ../server/assets/relay
          ../server/src
          ../third_party/ghostty/include
          ../branding/pico.svg
          ../branding/pico-256.png
        ]
        ++ lib.optional linux ../third_party/ghostty/x86_64-linux-gnu
      );
    };
    nativeBuildInputs =
      common.nativeBuildInputs
      ++ lib.optionals mac [
        unzip
        python3
      ]
      ++ lib.optionals linux [ makeWrapper ];
    buildPhase = ''
      ${setup}
      cp ${writeTextDir "Cargo.toml" manifest}/Cargo.toml desktop/Cargo.toml
      # Preserve Nix timestamps so Cargo fingerprints stay valid.
      cp -a ${cargoArtifacts} target
      chmod -R u+w target
    ''
    + lib.optionalString mac ''
      mkdir -p third_party/ghostty/macos-universal
      unzip -p ${ghostty} ghostty-vt.xcframework/macos-arm64_x86_64/libghostty-vt.a \
        > third_party/ghostty/macos-universal/libghostty-vt.a
    ''
    + ''
      cargo build --release --frozen --manifest-path desktop/Cargo.toml
      test "$(target/release/pico --version)" = "pico ${version}"
    '';
    installPhase =
      if linux then
        ''
          install -Dm755 target/release/pico "$out/bin/pico"
          install -Dm644 ${../LICENSE} "$out/share/licenses/pico/LICENSE"
          install -Dm644 desktop/packaging/io.pico.desktop.desktop "$out/share/applications/io.pico.desktop.desktop"
          install -Dm644 branding/pico.svg "$out/share/icons/hicolor/scalable/apps/io.pico.desktop.svg"
          install -Dm644 branding/pico-256.png "$out/share/icons/hicolor/256x256/apps/io.pico.desktop.png"
          substituteInPlace "$out/share/applications/io.pico.desktop.desktop" \
            --replace-fail 'Exec=pico' "Exec=$out/bin/pico"
          wrapProgram "$out/bin/pico" --prefix PATH : "${
            lib.makeBinPath [
              openssh
              xdg-utils
            ]
          }"
        ''
      else
        ''
          app="$out/Applications/pico.app/Contents"
          mkdir -p "$app/MacOS" "$app/Resources" "$out/bin"
          install -m755 target/release/pico "$app/MacOS/pico"
          install -Dm644 ${../LICENSE} "$app/Resources/Licenses/LICENSE"
          substitute desktop/packaging/Info.plist "$app/Info.plist" \
            --replace-fail '@VERSION@' '${version}' --replace-fail '@MINIMUM@' "$MACOSX_DEPLOYMENT_TARGET"
          python3 - <<'PY' > "$app/Resources/pico-cat.icns"
          import pathlib, struct, sys
          png = pathlib.Path('desktop/packaging/pico-1024.png').read_bytes()
          sys.stdout.buffer.write(struct.pack('>4sI4sI', b'icns', len(png)+16, b'ic10', len(png)+8) + png)
          PY
          ln -s ../Applications/pico.app/Contents/MacOS/pico "$out/bin/pico"
        '';
    # These libraries are loaded at runtime. Add them after the ELF shrink hook.
    postFixup =
      if linux then
        ''
          patchelf --add-rpath ${
            lib.makeLibraryPath [
              vulkan-loader
              wayland
            ]
          } "$out/bin/.pico-wrapped"
        ''
      else
        ''
          /usr/bin/codesign --force --sign - --timestamp=none "$out/Applications/pico.app"
          /usr/bin/codesign --verify --deep --strict "$out/Applications/pico.app"
        '';
    meta = {
      license = lib.licenses.gpl3Only;
      mainProgram = "pico";
      platforms = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
    };
  }
)
