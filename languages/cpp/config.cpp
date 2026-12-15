// AquaWM config program in C++ (POSIX sockets, standard library only).
// Build/run via ./languages/cpp/config (it rebuilds when this file changes);
// edit and save this file for an immediate hot reload.
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

namespace {

const char *const CONFIG =
    R"({"gaps":8,"mfact":0.6,"nmaster":1,"workspaces":4,)"
    R"("layout":"dwindle","split_ratio":0.5,"terminal":"kitty",)"
    R"("decorations":{"corner_radius":10,"border_width":2,)"
    R"("active_border":"#4ea1ff","inactive_border":"#3a3a44",)"
    R"("shadow":{"enabled":true,"size":18,"opacity":0.35,"all_windows":false}},)"
    R"("animations":{"enabled":true,"duration_ms":180,"curve":"ease-out",)"
    R"("window_close":true,"border_transition":true},)"
    R"("effects":{"window_opacity":1.0,"inactive_opacity":1.0}})";

std::string socket_path() {
    if (const char *override = std::getenv("AQUAWM_CONFIG_SOCKET");
        override != nullptr && *override != '\0') {
        return override;
    }
    if (const char *runtime = std::getenv("XDG_RUNTIME_DIR");
        runtime != nullptr && *runtime != '\0') {
        return std::string(runtime) + "/aquawm/config.sock";
    }
    return "/tmp/aquawm-" + std::to_string(static_cast<unsigned>(getuid())) + "/config.sock";
}

} // namespace

int main() {
    const std::string path = socket_path();
    struct sockaddr_un addr {};
    if (path.size() >= sizeof(addr.sun_path)) {
        std::fprintf(stderr, "config: socket path too long: %s\n", path.c_str());
        return 1;
    }
    addr.sun_family = AF_UNIX;
    std::memcpy(addr.sun_path, path.c_str(), path.size() + 1);

    const int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        std::perror("config: socket");
        return 1;
    }
    if (connect(fd, reinterpret_cast<struct sockaddr *>(&addr), sizeof(addr)) != 0) {
        std::fprintf(stderr, "config: cannot connect to %s: %s\n", path.c_str(),
                     std::strerror(errno));
        close(fd);
        return 1;
    }

    const std::string request =
        std::string("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"apply_config\","
                    "\"params\":{\"schema_version\":1,\"revision\":1,\"config\":") +
        CONFIG + "}}\n";
    std::size_t sent = 0;
    while (sent < request.size()) {
        const ssize_t n = write(fd, request.data() + sent, request.size() - sent);
        if (n < 0) {
            if (errno == EINTR) continue;
            std::fprintf(stderr, "config: write failed: %s\n", std::strerror(errno));
            close(fd);
            return 1;
        }
        sent += static_cast<std::size_t>(n);
    }

    std::string response;
    char buffer[4096];
    while (response.size() < 8192 && response.find('\n') == std::string::npos) {
        const ssize_t n = read(fd, buffer, sizeof(buffer));
        if (n < 0) {
            if (errno == EINTR) continue;
            std::fprintf(stderr, "config: read failed: %s\n", std::strerror(errno));
            close(fd);
            return 1;
        }
        if (n == 0) break;
        response.append(buffer, static_cast<std::size_t>(n));
    }
    close(fd);

    if (response.empty()) {
        std::fprintf(stderr, "config: connection closed without response\n");
        return 1;
    }
    if (response.find("\"id\":1") == std::string::npos) {
        std::fprintf(stderr, "config: unexpected response: %s\n", response.c_str());
        return 1;
    }
    if (response.find("\"error\":{") != std::string::npos) {
        std::fprintf(stderr, "config rejected: %s", response.c_str());
        return 1;
    }
    return 0;
}
