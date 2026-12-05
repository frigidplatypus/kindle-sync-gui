{
  description = "Kindle Sync — desktop Kindle notebook → SilverBullet sync";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;

      # Same desktop dep set as ~/development/nix/nix_packages/outl-dev (WebKitGTK stack).
      linuxDeps = pkgs: with pkgs; [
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
      frontend = pkgs: pkgs.buildNpmPackage {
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

      package = pkgs:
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
              --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.glib pkgs.dbus ]}
          '';

          doCheck = true;
        };
    in
    {
      packages = forAllSystems (system: {
        default = package nixpkgs.legacyPackages.${system};
      });

      devShells = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              clippy
              rustfmt
              rust-analyzer
              rustup
              cargo-tauri
              nodejs_22
              pkg-config
              nix-prefetch
            ];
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
            '';
          };
        });

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-rfc-style);
    };
}
