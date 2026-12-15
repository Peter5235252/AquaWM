// AquaWM config program in Java (JDK 16+ Unix-domain sockets, no dependencies).
// Build/run via ./languages/java/config (it compiles when this file changes);
// edit and save this file for an immediate hot reload.
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.channels.Channels;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

public final class Config {
    private static final String CONFIG = """
            {"gaps":8,"mfact":0.6,"nmaster":1,"workspaces":4,
             "layout":"dwindle","split_ratio":0.5,"terminal":"kitty",
             "decorations":{"corner_radius":10,"border_width":2,
             "active_border":"#4ea1ff","inactive_border":"#3a3a44",
             "shadow":{"enabled":true,"size":18,"opacity":0.35,"all_windows":false}},
             "animations":{"enabled":true,"duration_ms":180,"curve":"ease-out",
             "window_close":true,"border_transition":true},
             "effects":{"window_opacity":1.0,"inactive_opacity":1.0}}
            """.replace('\n', ' ');

    private static String socketPath() {
        String override = System.getenv("AQUAWM_CONFIG_SOCKET");
        if (override != null && !override.isEmpty()) {
            return override;
        }
        String runtime = System.getenv("XDG_RUNTIME_DIR");
        if (runtime != null && !runtime.isEmpty()) {
            return runtime + "/aquawm/config.sock";
        }
        try {
            Object uid = Files.getAttribute(Path.of("/proc/self"), "unix:uid");
            if (uid != null) {
                return "/tmp/aquawm-" + uid + "/config.sock";
            }
        } catch (Exception ignored) {
            // Fall through to the user-name based fallback below.
        }
        return "/tmp/aquawm-" + System.getProperty("user.name") + "/config.sock";
    }

    public static void main(String[] args) {
        String path = socketPath();
        try (SocketChannel channel = SocketChannel.open(StandardProtocolFamily.UNIX)) {
            channel.connect(UnixDomainSocketAddress.of(path));
            PrintWriter writer =
                    new PrintWriter(Channels.newWriter(channel, StandardCharsets.UTF_8));
            String request =
                    "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"apply_config\","
                            + "\"params\":{\"schema_version\":1,\"revision\":1,\"config\":"
                            + CONFIG + "}}";
            writer.print(request + "\n");
            writer.flush();

            BufferedReader reader =
                    new BufferedReader(
                            new InputStreamReader(
                                    Channels.newInputStream(channel), StandardCharsets.UTF_8));
            String line;
            while ((line = reader.readLine()) != null) {
                if (!line.contains("\"id\":1")) {
                    continue;
                }
                if (line.contains("\"error\":{")) {
                    System.err.println("config rejected: " + line);
                    System.exit(1);
                }
                return;
            }
            System.err.println("config: connection closed without response");
            System.exit(1);
        } catch (Exception error) {
            System.err.println("config: cannot apply via " + path + ": " + error.getMessage());
            System.exit(1);
        }
    }
}
