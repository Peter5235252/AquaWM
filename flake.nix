{
  description = "AquaWM: tiling Wayland compositor in memory-safe Rust on Smithay";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forEachSystem = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forEachSystem (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          runtimeDeps = with pkgs; [
            xwayland
            wayland
          ];
        in
        {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "aquawm";
            version = "0.1.0";
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./crates
                ./examples
                ./sessions
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = with pkgs; [
              pkg-config
              makeWrapper
            ];
            buildInputs = with pkgs; [
              libinput
              libseat
              libxkbcommon
              udev
              mesa
              libdrm
              wayland
            ];
            nativeCheckInputs = with pkgs; [ python3 ];

            doCheck = true;

            postInstall = ''
              install -Dm755 ${./sessions/aquawm-session} $out/bin/aquawm-session
              install -Dm644 ${./sessions/aquawm.desktop} \
                $out/share/wayland-sessions/aquawm.desktop
              wrapProgram $out/bin/aquawm-session \
                --prefix PATH : $out/bin \
                --prefix PATH : ${pkgs.lib.makeBinPath runtimeDeps}
              wrapProgram $out/bin/aquawm \
                --prefix PATH : ${pkgs.lib.makeBinPath runtimeDeps}
              substituteInPlace $out/share/wayland-sessions/aquawm.desktop \
                --replace-fail 'TryExec=aquawm-session' "TryExec=$out/bin/aquawm-session" \
                --replace-fail 'Exec=aquawm-session' "Exec=$out/bin/aquawm-session"
            '';

            passthru.providedSessions = [ "aquawm" ];

            meta = with pkgs.lib; {
              description = "Tiling Wayland compositor in Rust on Smithay";
              license = licenses.asl20;
              platforms = platforms.linux;
              mainProgram = "aquawm";
            };
          };
        }
      );

      devShells = forEachSystem (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.default ];
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer
              alacritty
              xmessage
            ];
          };
        }
      );

      nixosModules.aquawm =
        { config, lib, pkgs, ... }:
        let
          cfg = config.programs.aquawm;
        in
        {
          options.programs.aquawm = {
            enable = lib.mkEnableOption "AquaWM tiling Wayland compositor";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
              description = "AquaWM package providing bin/aquawm and the session file.";
            };
          };

          config = lib.mkIf cfg.enable {
            services.displayManager.sessionPackages = [ cfg.package ];
          };
        };

      nixosModules.default = self.nixosModules.aquawm;
    };
}
