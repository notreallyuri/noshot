{
  description = "noshot — screenshot, annotation, OCR, and screen-recording tool for Hyprland";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          inherit (pkgs) lib;
          runtimeLibs = [
            pkgs.wayland
            pkgs.libxkbcommon
          ];
          runtimeBins = [
            pkgs.fontconfig
            pkgs.pulseaudio
            pkgs.gpu-screen-recorder
          ];
        in
        {
          noshot = pkgs.rustPlatform.buildRustPackage {
            pname = "noshot";
            version = "0.1.0";

            src = lib.cleanSourceWith {
              src = self;
              filter = path: type: (baseNameOf path != "target") && (lib.cleanSourceFilter path type);
            };

            cargoLock = {
              lockFile = ./Cargo.lock;
            };

            nativeBuildInputs = [
              pkgs.pkg-config
              pkgs.makeWrapper
            ];

            buildInputs = runtimeLibs;

            postInstall = ''
              wrapProgram $out/bin/noshot \
                --suffix PATH : ${lib.makeBinPath runtimeBins} \
                --suffix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
            '';

            meta = {
              description = "Screenshot and screen-recording tool for Hyprland";
              homepage = "https://github.com/notreallyuri/noshot";
              license = with lib.licenses; [
                mit
                asl20
              ];
              mainProgram = "noshot";
              platforms = lib.platforms.linux;
            };
          };

          default = self.packages.${system}.noshot;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              rustc
              cargo
              clippy
              rustfmt
              rust-analyzer
              pkg-config
              wayland
              libxkbcommon
              fontconfig
              pulseaudio
              gpu-screen-recorder
            ];
          };
        }
      );
    };
}
