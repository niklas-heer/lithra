// Keep the interpreter and its entry point relative to the installed command.
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#ifdef __APPLE__
#include <mach-o/dyld.h>
#include <stdint.h>
#include <stdlib.h>
#endif

int main(int argc, char **argv) {
    char path[PATH_MAX], program[PATH_MAX], script[PATH_MAX], entry[PATH_MAX];
#ifdef __APPLE__
    // macOS has no /proc and reports the path as invoked, so resolve symlinks.
    char invoked[PATH_MAX];
    uint32_t size = sizeof(invoked);
    if (_NSGetExecutablePath(invoked, &size) || !realpath(invoked, path)) return 126;
#else
    ssize_t n = readlink("/proc/self/exe", path, sizeof(path));
    if (n <= 0 || n >= (ssize_t)sizeof(path)) return 126;
    path[n] = 0;
#endif
    char *name = strrchr(path, '/');
    if (!name) return 126;
    *name++ = 0;
    if (snprintf(program, sizeof(program), "%s/../lib/lithra-apps/%s/bin/" INTERPRETER, path, name) >= PATH_MAX ||
        snprintf(script, sizeof(script), "%s/../lib/lithra-apps/%s/entry", path, name) >= PATH_MAX) return 126;
    FILE *f = fopen(script, "r");
    if (!f || !fgets(entry, sizeof(entry), f) || !feof(f)) return 126;
    fclose(f);
    if (snprintf(script, sizeof(script), "%s/../lib/lithra-apps/%s/source/%s", path, name, entry) >= PATH_MAX) return 126;
    char *args[argc + 4];
    int i = 0;
    args[i++] = program;
    if (!strcmp(INTERPRETER, "python3")) args[i++] = "-B";
    args[i++] = script;
    for (int j = 1; j < argc; j++) args[i++] = argv[j];
    args[i] = NULL;
    execv(program, args);
    perror(program);
    return 126;
}
