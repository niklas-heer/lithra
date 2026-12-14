# Recipes supply data. Only the pinned builders and upstream build systems run.
{ planJSON }:
let
  plan = builtins.fromJSON planJSON;
  source = builtins.fetchTarball {
    url = "https://github.com/NixOS/nixpkgs/archive/${plan.nixpkgs.rev}.tar.gz";
    inherit (plan.nixpkgs) sha256;
  };
  pkgs = import source { config = {}; overlays = []; };

  configure = spec: inputs: archive:
    pkgs.stdenv.mkDerivation {
      pname = spec.name;
      inherit (spec) version;
      src = pkgs.fetchurl {
        inherit (archive) url;
        hash = archive.sha256;
      };
      __structuredAttrs = true;
      strictDeps = true;
      enableParallelBuilding = true;
      nativeBuildInputs = [ pkgs.pkg-config ];
      buildInputs = inputs;
      configureFlags = archive.configure;
    };

  toolkit = spec: inputs:
    pkgs.buildEnv {
      name = "${spec.name}-${spec.version}";
      paths = inputs;
      pathsToLink = [ "/bin" "/share/man" ];
      postBuild = ''
        mkdir -p "$out/share/lithra"
        cp ${builtins.toFile "plan.json" (builtins.toJSON plan)} "$out/share/lithra/plan.json"
      '';
    };

  add = resolved: spec:
    let
      inputs = map (name: resolved.${name}) spec.dependencies;
      base = pkgs.${spec.name};
      args = pkgs.lib.getAttrs spec.dependencies resolved // spec.flags;
      build = spec.build or "Nixpkgs";
      pkg =
        if build == "Toolkit" then toolkit spec inputs
        else if build ? Configure then configure spec inputs build.Configure
        else if args == {} then base
        else base.override args;
    in
      if !pkgs.lib.isDerivation pkg then
        throw "Lithra: ${spec.name} is not a derivation"
      else if build != "Toolkit" && pkg.version != spec.version then
        throw "Lithra: ${spec.name} expected ${spec.version}, got ${pkg.version}"
      else
        resolved // { ${spec.name} = pkg; };
  packages = builtins.foldl' add {} plan.packages;
in
packages.${plan.root}
