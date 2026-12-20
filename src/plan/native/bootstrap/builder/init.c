/* PID 1 for the standalone seed machine. No disks or network required. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/wait.h>
#include <unistd.h>

static int run(const char *arg)
{
    pid_t pid = fork();
    if (pid == 0) {
        execl("/bin/bash", "bash", arg, (char *)0);
        _exit(127);
    }
    int status;
    return pid > 0 && waitpid(pid, &status, 0) == pid &&
           WIFEXITED(status) && WEXITSTATUS(status) == 0;
}

static int setup(void)
{
    return !mount("devtmpfs", "/dev", "devtmpfs", 0, NULL) &&
           !mount("/dev/null", "/dev/null", NULL, MS_BIND, NULL) &&
           !mount("proc", "/proc", "proc", 0, NULL) &&
           !mount("sysfs", "/sys", "sysfs", 0, NULL) &&
           !symlink("/proc/self/fd", "/dev/fd");
}

int main(void)
{
    if (getpid() != 1) return 1;
    setenv("PATH", "/usr/bin:/bin", 1);
    setenv("HOME", "/root", 1);
    char args[4096] = {0};
    int ready = setup();
    FILE *f = fopen("/proc/cmdline", "r");
    if (f) {
        if (!fgets(args, sizeof args, f)) ready = 0;
        fclose(f);
    } else ready = 0;
    char *stage = strstr(args, "lithra.stage=");
    if (stage && strncmp(stage, "lithra.stage=tinycc", 19)) ready = 0;
    if (ready && run("/recipe/root/rebuild")) {
        puts("LITHRA SEED PASSED");
        if (!strstr(args, "lithra.check")) {
            setenv("PATH", "/out/usr/bin:/usr/bin:/bin", 1);
            puts("Rebuilt compiler in /out/usr/bin. Exit to power off.");
            run("-i");
        }
    } else puts("LITHRA SEED FAILED");
    fflush(NULL);
    sync();
    reboot(RB_POWER_OFF);
    reboot(RB_AUTOBOOT);
    return 1;
}
