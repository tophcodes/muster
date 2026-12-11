{
  perSystem = {pkgs, ...}: {
    packages.default = pkgs.rustPlatform.buildRustPackage {
      pname = "muster";
      version = (builtins.fromTOML (builtins.readFile ../Cargo.toml)).package.version;

      src = builtins.path {
        path = ../.;
        name = "muster-source";
        filter = path: _type: let
          name = baseNameOf path;
        in
          !(builtins.elem name ["target" "nix" "flake.nix" "flake.lock" ".jj"]);
      };

      cargoLock.lockFile = ../Cargo.lock;

      # muster runs the git and jj the caller has on PATH, so a repository is
      # never touched by two jj versions with different defaults. The bundled
      # git and jj are a fallback for a PATH that lacks them.
      nativeBuildInputs = [pkgs.makeBinaryWrapper];
      nativeCheckInputs = [pkgs.git pkgs.jujutsu];

      postInstall = ''
        wrapProgram $out/bin/muster \
          --suffix PATH : ${pkgs.lib.makeBinPath [pkgs.git pkgs.jujutsu]}
      '';

      meta = {
        description = "Directories and bookmarks for parallel agent sessions";
        mainProgram = "muster";
        platforms = pkgs.lib.platforms.unix;
      };
    };

    devShells.default = pkgs.mkShell {
      packages = [pkgs.cargo pkgs.rustc pkgs.clippy pkgs.rustfmt pkgs.git pkgs.jujutsu];
    };
  };
}
