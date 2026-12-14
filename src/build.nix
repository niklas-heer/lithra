# The only code evaluated by Nix is this adapter and the pinned nixpkgs tree.
{ planJSON }:
let
  plan = builtins.fromJSON planJSON;
  source = builtins.fetchTarball {
    url = "https://github.com/NixOS/nixpkgs/archive/${plan.nixpkgs.rev}.tar.gz";
    inherit (plan.nixpkgs) sha256;
  };
  pkgs = import source { config = {}; overlays = []; };
  add = resolved: spec:
    let
      base = pkgs.${spec.name};
      inputs = builtins.listToAttrs (map (name: {
        inherit name;
        value = resolved.${name};
      }) spec.dependencies);
      args = inputs // spec.flags;
      pkg = if args == {} then base else base.override args;
    in
      if !pkgs.lib.isDerivation pkg then
        throw "Lithra: ${spec.name} is not a derivation"
      else if pkg.version != spec.version then
        throw "Lithra: ${spec.name} expected ${spec.version}, got ${pkg.version}"
      else
        resolved // { ${spec.name} = pkg; };
  packages = builtins.foldl' add {} plan.packages;
in
packages.${plan.root}
