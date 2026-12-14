{
  hostname = "studio";
  packages = [ "jq" "ripgrep" "git" "darkhttpd" ];
  users = [ "dev" ];
  build = [ "echo '{\"message\":\"Hello from Lithra\"}' > /out/index.html" ];
  services = [{
    name = "site";
    user = "dev";
    run = "darkhttpd /opt/project --port 8080";
    ready = "wget -qO- http://127.0.0.1:8080 | jq -e .message";
  }];
  checks = [
    "id dev"
    "git --version"
    "wget -qO- http://127.0.0.1:8080 | jq -r .message | rg Lithra"
  ];
  sources = [];
  network = false;
  memory = 768;
  cpus = 2;
  desktop = false;
}
