/* AquaWM config program in C (POSIX sockets, no dependencies).
 * Build/run via ./languages/c/config (it rebuilds when this file changes);
 * edit and save this file for an immediate hot reload.
 */
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static const char CONFIG[] =
    "{\"gaps\":8,\"mfact\":0.6,\"nmaster\":1,\"workspaces\":4,"
    "\"layout\":\"dwindle\",\"split_ratio\":0.5,\"terminal\":\"kitty\","
    "\"decorations\":{\"corner_radius\":10,\"border_width\":2,"
    "\"active_border\":\"#4ea1ff\",\"inactive_border\":\"#3a3a44\","
    "\"shadow\":{\"enabled\":true,\"size\":18,\"opacity\":0.35,"
    "\"all_windows\":false}},"
    "\"animations\":{\"enabled\":true,\"duration_ms\":180,"
    "\"curve\":\"ease-out\",\"window_close\":true,"
    "\"border_transition\":true},"
    "\"effects\":{\"window_opacity\":1.0,\"inactive_opacity\":1.0}}";

static int resolve_socket(char *out, size_t cap) {
    const char *override = getenv("AQUAWM_CONFIG_SOCKET");
    if (override != NULL && override[0] != '\0') {
        return snprintf(out, cap, "%s", override) < (int)cap ? 0 : -1;
    }
    const char *runtime = getenv("XDG_RUNTIME_DIR");
    if (runtime != NULL && runtime[0] != '\0') {
        return snprintf(out, cap, "%s/aquawm/config.sock", runtime) < (int)cap ? 0 : -1;
    }
    return snprintf(out, cap, "/tmp/aquawm-%u/config.sock", (unsigned)getuid()) < (int)cap
               ? 0
               : -1;
}

int main(void) {
    char path[256];
    if (resolve_socket(path, sizeof(path)) != 0) {
        fprintf(stderr, "config: socket path too long\n");
        return 1;
    }
    if (strlen(path) >= sizeof(((struct sockaddr_un *)0)->sun_path)) {
        fprintf(stderr, "config: socket path too long: %s\n", path);
        return 1;
    }

    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        perror("config: socket");
        return 1;
    }
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);
    if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        fprintf(stderr, "config: cannot connect to %s: %s\n", path, strerror(errno));
        close(fd);
        return 1;
    }

    const char *prefix =
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"apply_config\","
        "\"params\":{\"schema_version\":1,\"revision\":1,\"config\":";
    const char *suffix = "}}\n";
    size_t total = strlen(prefix) + strlen(CONFIG) + strlen(suffix);
    char *request = malloc(total + 1);
    if (request == NULL) {
        fprintf(stderr, "config: out of memory\n");
        close(fd);
        return 1;
    }
    snprintf(request, total + 1, "%s%s%s", prefix, CONFIG, suffix);

    size_t sent = 0;
    while (sent < total) {
        ssize_t n = write(fd, request + sent, total - sent);
        if (n < 0) {
            if (errno == EINTR) continue;
            fprintf(stderr, "config: write failed: %s\n", strerror(errno));
            free(request);
            close(fd);
            return 1;
        }
        sent += (size_t)n;
    }
    free(request);

    char response[8192];
    size_t used = 0;
    response[0] = '\0';
    while (used + 1 < sizeof(response)) {
        ssize_t n = read(fd, response + used, sizeof(response) - 1 - used);
        if (n < 0) {
            if (errno == EINTR) continue;
            fprintf(stderr, "config: read failed: %s\n", strerror(errno));
            close(fd);
            return 1;
        }
        if (n == 0) break;
        used += (size_t)n;
        response[used] = '\0';
        if (strchr(response, '\n') != NULL) break;
    }
    close(fd);

    if (used == 0) {
        fprintf(stderr, "config: connection closed without response\n");
        return 1;
    }
    if (strstr(response, "\"id\":1") == NULL) {
        fprintf(stderr, "config: unexpected response: %s\n", response);
        return 1;
    }
    if (strstr(response, "\"error\":{") != NULL) {
        fprintf(stderr, "config rejected: %s", response);
        return 1;
    }
    return 0;
}
