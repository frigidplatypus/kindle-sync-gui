{
  description = "Kindle Sync — desktop Kindle notebook → SilverBullet sync";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;

      # Same desktop dep set as ~/development/nix/nix_packages/outl-dev (WebKitGTK stack).
      linuxDeps =
        pkgs: with pkgs; [
          webkitgtk_4_1
          gtk3
          cairo
          gdk-pixbuf
          glib
          dbus
          openssl
          libsoup_3
          librsvg
          libappindicator-gtk3
          zlib
        ];

      # Vanilla TS/Vite build. $out = { dist } only: the Rust package embeds
      # exactly what tauri.conf.json (frontendDist = "../dist") points at.
      frontend =
        pkgs:
        pkgs.buildNpmPackage {
          pname = "kindle-sync-gui-frontend";
          version = "0.1.0";
          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter =
              path: _type:
              builtins.any (p: pkgs.lib.hasPrefix p (toString path)) [
                (toString ./package.json)
                (toString ./package-lock.json)
                (toString ./tsconfig.json)
                (toString ./vite.config.ts)
                (toString ./index.html)
                (toString ./src)
              ];
          };
          npmDepsHash = "sha256-nKJtSTMPFYUTkSvsIOb1V0daJIPwrqlYaME/tKZd6G0=";

          # default buildPhase runs `npm run build` (tsc && vite) → dist/;
          # publish at $out root so frontendDist = "../dist" finds index.html.
          installPhase = ''
            runHook preInstall
            test -f dist/index.html
            mkdir -p $out
            cp -r dist/* $out/
            runHook postInstall
          '';
        };

      # Desktop entry referencing the installed binary/icon (absolute store
      # paths so it works from any profile install).
      desktopEntry =
        pkgs:
        pkgs.writeTextFile {
          name = "kindle-sync-gui.desktop";
          text = ''
            [Desktop Entry]
            Type=Application
            Name=Kindle Sync
            Comment=Desktop Kindle notebook to SilverBullet sync
            Exec=kindle-sync-gui
            Icon=kindle-sync-gui
            Terminal=false
            Categories=Utility;
            StartupWMClass=kindle-sync-gui
          '';
        };
      package =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = "kindle-sync-gui";
          version = "0.1.0";
          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter =
              path: _type:
              !(pkgs.lib.hasSuffix "/target" (toString path))
              && !pkgs.lib.hasPrefix "${toString ./src-tauri/target}" (toString path);
          };

          buildAndTestSubdir = "src-tauri";
          cargoLock.lockFile = ./src-tauri/Cargo.lock;
          cargoBuildFlags = [
            "--features"
            "tauri/custom-protocol"
          ];

          nativeBuildInputs = with pkgs; [
            pkg-config
            makeWrapper
            wrapGAppsHook3
            gobject-introspection
            desktop-file-utils
          ];
          buildInputs = linuxDeps pkgs;

          # Vanilla TS/Vite frontend lands where tauri.conf.json
          # (frontendDist = "../dist") looks for it, relative to src-tauri/.
          # Tripwire: an empty dist embeds as "asset not found: index.html"
          # at launch — fail the build instead.
          preBuild = ''
            rm -rf dist
            cp -r ${frontend pkgs} dist
            test -f dist/index.html || {
              echo "ERROR: frontend dist has no index.html (contents:"
              find dist -maxdepth 2 | sort
              exit 1
            }
          '';

          postInstall = ''
            wrapProgram $out/bin/kindle-sync-gui \
              --prefix PATH : ${
                pkgs.lib.makeBinPath [
                  pkgs.glib
                  pkgs.dbus
                ]
              }

            # Desktop entry + icon so GNOME/other DEs find the app.
            install -Dm644 ${desktopEntry pkgs} $out/share/applications/kindle-sync-gui.desktop
            install -Dm644 ${./assets/icon.png} $out/share/icons/hicolor/512x512/apps/kindle-sync-gui.png
          '';

          passthru.desktopFile = desktopEntry pkgs;

          doCheck = true;
        };

      # Pinned AppImage tooling (appimagetool + type-2 runtime). The runtime
      # is passed via --runtime-file so the build never hits the network for
      # it; appimagetool only needs network for its own squashfs runtime
      # download, which --runtime-file preempts.
      appimageTools =
        { system, pkgs }:
        let
          runtimeArch =
            {
              "x86_64-linux" = "x86_64";
              "aarch64-linux" = "aarch64";
            }
            .${system} or (throw "unsupported system ${system}");
          runtimeHash =
            {
              "x86_64-linux" = "sha256-YXqncxTVfIuOT66cPws1r3sw1VKctp6Y9k+SUQ7ZikY=";
              "aarch64-linux" = "sha256-mnKnRNIhV2yTR+wHQkOsxcPHVoiWsScU4Ogunwv0eQA=";
            }
            .${system};
          toolHash =
            {
              "x86_64-linux" = "sha256-6MEWnEr2bDGE1+4RBxPUvgS+/mcfo1jiwVke6EBVOwM=";
              "aarch64-linux" = "sha256-6MEWnEr2bDGE1+4RBxPUvgS+/mcfo1jiwVke6EBVOwM=";
            }
            .${system};
        in
        {
          runtime = pkgs.fetchurl {
            url = "https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-${runtimeArch}";
            hash = runtimeHash;
          };
          tool = pkgs.stdenv.mkDerivation {
            pname = "appimagetool";
            version = "continuous";
            src = pkgs.fetchurl {
              url = "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${runtimeArch}.AppImage";
              hash = toolHash;
            };
            nativeBuildInputs = [ pkgs.binutils ];
            buildInputs = [ pkgs.autoPatchelfHook ];
            unpackPhase = ''
              runHook preUnpack
              cp $src appimagetool.AppImage
              chmod +x appimagetool.AppImage
              ./appimagetool.AppImage --appimage-extract >/dev/null
              runHook postUnpack
            '';
            installPhase = ''
              runHook preInstall
              mkdir -p $out/bin $out/lib
              cp -r squashfs-root/usr/bin/* $out/bin/
              cp -r squashfs-root/usr/lib/* $out/lib/ 2>/dev/null || true
              runHook postInstall
            '';
          };
        };

      # AppImage build: linuxdeploy collects the Nix-built binary's shared
      # libraries into an AppDir, then appimagetool squashes it with the
      # pinned type-2 runtime. Output: a single self-contained .AppImage.
      appimage =
        pkgs: system:
        let
          tools = appimageTools { inherit system pkgs; };
          bin = package pkgs;
          icon = ./assets/icon.png;
          arch = if pkgs.stdenv.hostPlatform.isAarch64 then "aarch64" else "x86_64";
        in
        pkgs.stdenv.mkDerivation {
          pname = "kindle-sync-gui-appimage";
          version = "0.1.0";

          # The AppImage is an ELF with an appended squashfs; stdenv's strip
          # and patchelf phases rewrite the ELF and drop the payload.
          dontStrip = true;
          dontPatchELF = true;

          nativeBuildInputs = [
            pkgs.linuxdeploy
            pkgs.patchelf
            # linuxdeploy blacklists glibc-adjacent libs (libz, libX11,
            # libstdc++, etc.) even when they're in the nix closure. These
            # provide the .so files we copy manually in buildPhase.
            pkgs.zlib
            pkgs.libX11
            pkgs.libxcb
            pkgs.libdrm
            pkgs.mesa
            pkgs.libgbm
            pkgs.wayland
            pkgs.expat
            pkgs.fontconfig
            pkgs.freetype
            pkgs.fribidi
            pkgs.harfbuzz
            pkgs.gmp
            pkgs.libgpg-error
            pkgs.stdenv.cc.cc.lib
            pkgs.sqlite
          ];

          buildInputs = [ bin ];

          unpackPhase = ''
            runHook preUnpack
            mkdir -p appdir/usr/bin appdir/usr/lib
            cp ${bin}/bin/..kindle-sync-gui-wrapped-wrapped appdir/usr/bin/kindle-sync-gui
            chmod +w appdir/usr/bin/kindle-sync-gui
            runHook postUnpack
          '';

          buildPhase = ''
            runHook preBuild

            # linuxdeploy copy-mode: recursively resolves and copies every
            # shared library (transitive deps included) into the AppDir.
            ARCH=${arch} linuxdeploy \
              --appdir appdir \
              --executable appdir/usr/bin/kindle-sync-gui

            # linuxdeploy blacklists glibc-adjacent libs (libz, libX11,
            # libstdc++, etc.) even when they're in the nix closure. Copy
            # them manually from nativeBuildInputs.
            for pkg in $(echo ${
              pkgs.lib.makeLibraryPath [
                pkgs.zlib
                pkgs.libX11
                pkgs.libxcb
                pkgs.libdrm
                pkgs.mesa
                pkgs.libgbm
                pkgs.wayland
                pkgs.expat
                pkgs.fontconfig
                pkgs.freetype
                pkgs.fribidi
                pkgs.harfbuzz
                pkgs.gmp
                pkgs.libgpg-error
                pkgs.stdenv.cc.cc.lib
                pkgs.sqlite
              ]
            } | tr ':' ' '); do
              if [ -d "$pkg" ]; then
                cp -n "$pkg"/*.so* appdir/usr/lib/ 2>/dev/null || true
              fi
            done

            # The binary's PT_INTERP points to a nix store path that won't
            # exist on non-NixOS systems. Patch it to the system loader.
            # The binary needs GLIBC_2.39 max; Ubuntu 24.04 has 2.39.
            patchelf --set-interpreter /lib64/ld-linux-x86-64.so.2 \
              appdir/usr/bin/kindle-sync-gui

            # Desktop file + icon so the AppImage integrates with the desktop.
            mkdir -p appdir/usr/share/applications appdir/usr/share/icons/hicolor/512x512/apps
            cat > appdir/usr/share/applications/kindle-sync-gui.desktop <<EOF
            [Desktop Entry]
            Name=Kindle Sync
            Comment=Desktop Kindle notebook to SilverBullet sync
            Exec=kindle-sync-gui
            Icon=kindle-sync-gui
            Terminal=false
            Type=Application
            Categories=Utility;
            EOF
            cp ${icon} appdir/usr/share/icons/hicolor/512x512/apps/kindle-sync-gui.png
            ln -sf usr/share/applications/kindle-sync-gui.desktop appdir/kindle-sync-gui.desktop
            ln -sf usr/share/icons/hicolor/512x512/apps/kindle-sync-gui.png appdir/.DirIcon

            cat > appdir/AppRun <<'EOF'
            #!/bin/sh
            SELF=$(readlink -f "$0")
            HERE=''${SELF%/*}
            exec "$HERE/usr/bin/kindle-sync-gui" "$@"
            EOF
            chmod +x appdir/AppRun

            # Use the extracted appimagetool binary directly (no
            # --appimage-extract-and-run flag — that's for the AppImage
            # wrapper). --runtime-file uses the pinned type-2 runtime.
            ARCH=${arch} PATH="${tools.tool}/bin:$PATH" ${tools.tool}/bin/appimagetool \
              --runtime-file ${tools.runtime} \
              appdir \
              Kindle_Sync-0.1.0-${arch}.AppImage

            runHook postBuild
          '';

          installPhase = ''
            runHook preInstall
            mkdir -p $out/bin
            cp Kindle_Sync-0.1.0-${arch}.AppImage $out/bin/
            chmod +x $out/bin/*.AppImage
            runHook postInstall
          '';
        };
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = package pkgs;
          appimage = appimage pkgs system;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages =
              (with pkgs; [
              cargo
              rustc
              clippy
              rustfmt
              rust-analyzer
              rustup
              cargo-tauri
              nodejs_24
              pkg-config
              nix-prefetch
              ]) ++ (import ./nix/loader.nix { inherit pkgs; });
            buildInputs = linuxDeps pkgs ++ [ pkgs.cargo ];
            shellHook = ''
              export WEBKIT_DISABLE_COMPOSITING_MODE=1
              export WEBKIT_DISABLE_DMABUF_RENDERER=1
              # rustup toolchain binaries (cargo-clippy, rustfmt) need libz.
              export LD_LIBRARY_PATH="${pkgs.zlib}/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              # nix cargo proxies to the rustup toolchain; ensure review
              # components exist so `cargo clippy`/`cargo fmt` work.
              if ! rustup component list --installed 2>/dev/null | grep -q clippy; then
                rustup component add clippy rustfmt rust-analysis 2>/dev/null || true
              fi
              ${import ./nix/hooks.nix { inherit pkgs; }}
            '';
          };
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-rfc-style);
    };
}
