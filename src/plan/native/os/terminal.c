/* A single-user console for the optional, isolated VNC guest. */
#include <arpa/inet.h>
#include <poll.h>
#include <pty.h>
#include <rfb/rfb.h>
#include <rfb/keysym.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>
#include <vterm.h>
#include "font.h"

enum { COLS = 80, ROWS = 30, SCALE = 2, CELL = 8 * SCALE,
       WIDTH = COLS * CELL, HEIGHT = ROWS * CELL };
static uint32_t pixels[HEIGHT][WIDTH];
static int master;
static VTerm *terminal;
static VTermModifier modifiers;

static void send_keys(const char *s, size_t len, void *unused) {
    if (write(master, s, len) != (ssize_t)len) exit(1);
}

static void keyboard(rfbBool down, rfbKeySym key, rfbClientPtr client) {
    VTermModifier flag = VTERM_MOD_NONE;
    switch (key) {
        case XK_Control_L: case XK_Control_R: flag = VTERM_MOD_CTRL; break;
        case XK_Alt_L: case XK_Alt_R: flag = VTERM_MOD_ALT; break;
    }
    if (flag) {
        modifiers = down ? modifiers | flag : modifiers & ~flag;
        return;
    }
    if (!down) return;
    VTermKey special;
    switch (key) {
        case XK_Return: special = VTERM_KEY_ENTER; break;
        case XK_BackSpace: special = VTERM_KEY_BACKSPACE; break;
        case XK_Tab: special = VTERM_KEY_TAB; break;
        case XK_Escape: special = VTERM_KEY_ESCAPE; break;
        case XK_Up: special = VTERM_KEY_UP; break;
        case XK_Down: special = VTERM_KEY_DOWN; break;
        case XK_Left: special = VTERM_KEY_LEFT; break;
        case XK_Right: special = VTERM_KEY_RIGHT; break;
        case XK_Home: special = VTERM_KEY_HOME; break;
        case XK_End: special = VTERM_KEY_END; break;
        case XK_Delete: special = VTERM_KEY_DEL; break;
        default:
            if (key >= 32 && key < 127) vterm_keyboard_unichar(terminal, key, modifiers);
            return;
    }
    vterm_keyboard_key(terminal, special, modifiers);
}

static uint32_t rgb(VTermScreen *screen, VTermColor color) {
    if (VTERM_COLOR_IS_DEFAULT_BG(&color)) return 0x10212b;
    if (VTERM_COLOR_IS_DEFAULT_FG(&color)) return 0xe7fff8;
    vterm_screen_convert_color_to_rgb(screen, &color);
    return color.rgb.red << 16 | color.rgb.green << 8 | color.rgb.blue;
}

static void render(VTermScreen *screen, rfbScreenInfoPtr display) {
    VTermPos cursor;
    vterm_state_get_cursorpos(vterm_obtain_state(terminal), &cursor);
    for (int row = 0; row < ROWS; row++) {
        for (int col = 0; col < COLS; col++) {
            VTermScreenCell cell = {0};
            vterm_screen_get_cell(screen, (VTermPos){row, col}, &cell);
            unsigned ch = cell.chars[0] < 128 ? cell.chars[0] : '?';
            uint32_t fg = rgb(screen, cell.fg), bg = rgb(screen, cell.bg);
            int reverse = cell.attrs.reverse ^ (row == cursor.row && col == cursor.col);
            for (int y = 0; y < CELL; y++) {
                for (int x = 0; x < CELL; x++) {
                    int bit = (font8x8_basic[ch][y/SCALE] >> (x/SCALE)) & 1;
                    pixels[row*CELL+y][col*CELL+x] = (bit ^ reverse) ? fg : bg;
                }
            }
        }
    }
    rfbMarkRectAsModified(display, 0, 0, WIDTH, HEIGHT);
}

int main(void) {
    struct winsize size = { .ws_row = ROWS, .ws_col = COLS };
    pid_t pid = forkpty(&master, NULL, NULL, &size);
    if (pid < 0) return 1;
    if (pid == 0) {
        setenv("TERM", "xterm", 1);
        setenv("PS1", "dev@lithra $ ", 1);
        if (!getenv("HOME") || chdir(getenv("HOME"))) _exit(1);
        execl("/bin/bash", "bash", "-i", NULL);
        _exit(1);
    }
    terminal = vterm_new(ROWS, COLS);
    VTermScreen *screen = vterm_obtain_screen(terminal);
    vterm_screen_enable_altscreen(screen, 1);
    vterm_screen_reset(screen, 1);
    vterm_output_set_callback(terminal, send_keys, NULL);
    rfbScreenInfoPtr display = rfbGetScreen(NULL, NULL, WIDTH, HEIGHT, 8, 3, 4);
    if (!display) return 1;
    display->desktopName = "Lithra";
    display->frameBuffer = (char *)pixels;
    display->serverFormat.redShift = 16;
    display->serverFormat.greenShift = 8;
    display->serverFormat.blueShift = 0;
    display->kbdAddEvent = keyboard;
    display->port = 5900;
    display->listenInterface = htonl(getenv("LITHRA_DISPLAY") ? INADDR_ANY : INADDR_LOOPBACK);
    rfbInitServer(display);
    if (display->listenSock < 0) return 1;
    struct pollfd input = { .fd = master, .events = POLLIN };
    int ready = 0;
    while (rfbIsActive(display)) {
        rfbProcessEvents(display, 16000);
        if (poll(&input, 1, 0) <= 0) continue;
        char data[4096];
        ssize_t n = read(master, data, sizeof data);
        if (n <= 0) break;
        vterm_input_write(terminal, data, n);
        render(screen, display);
        if (!ready) {
            puts("Lithra terminal ready");
            fflush(stdout);
            ready = 1;
        }
    }
    close(master);
    waitpid(pid, NULL, 0);
    return !ready;
}
