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
      ];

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
        # `npm run build` (tsc && vite build) lands in dist/; publish that at
        # $out root so frontendDist = "../dist" finds index.html there.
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

          # tauri-build embeds assets from frontendDist (tauri.conf.json says
          # "../dist", resolved relative to src-tauri/). The nix source tree is
          # read-only, so point frontendDist at the built frontend derivation
          # via TAURI_CONFIG (merged into the parsed config at build time).
          env.TAURI_CONFIG = builtins.toJSON {
            build = { frontendDist = "${frontend pkgs}"; };
          };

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
              cargo-tauri
              nodejs_22
              pkg-config
              nix-prefetch
            ];
            buildInputs = linuxDeps pkgs ++ [ pkgs.cargo ];
            shellHook = ''
              export WEBKIT_DISABLE_COMPOSITING_MODE=1
              export WEBKIT_DISABLE_DMABUF_RENDERER=1
            '';
          };
        });

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-rfc-style);
    };
}
