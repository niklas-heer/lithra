{
  hostname = "studio";
  packages = [ "jq" "ripgrep" "git" ];
  users = [ "dev" ];
  build = [ "echo '{\"message\":\"Hello from Lithra\"}' > /out/index.html" ];
  services = [{
    name = "site";
    user = "dev";
    retries = 2;
    run = "exec busybox httpd -f -p 8080 -h /opt/project";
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
