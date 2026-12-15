// AquaWM config program in Go (stdlib only, direct JSON-RPC Unix socket).
// Build/run via ./languages/go/config (it rebuilds when this file changes);
// edit and save this file for an immediate hot reload.
package main

import (
	"bufio"
	"fmt"
	"net"
	"os"
	"strings"
)

const configJSON = `{"gaps":8,"mfact":0.6,"nmaster":1,"workspaces":4,"layout":"dwindle","split_ratio":0.5,"terminal":"kitty","decorations":{"corner_radius":10,"border_width":2,"active_border":"#4ea1ff","inactive_border":"#3a3a44","shadow":{"enabled":true,"size":18,"opacity":0.35,"all_windows":false}},"animations":{"enabled":true,"duration_ms":180,"curve":"ease-out","window_close":true,"border_transition":true},"effects":{"window_opacity":1.0,"inactive_opacity":1.0}}`

func socketPath() string {
	if override := os.Getenv("AQUAWM_CONFIG_SOCKET"); override != "" {
		return override
	}
	if runtime := os.Getenv("XDG_RUNTIME_DIR"); runtime != "" {
		return runtime + "/aquawm/config.sock"
	}
	return fmt.Sprintf("/tmp/aquawm-%d/config.sock", os.Getuid())
}

func main() {
	path := socketPath()
	conn, err := net.Dial("unix", path)
	if err != nil {
		fmt.Fprintf(os.Stderr, "config: cannot connect to %s: %v\n", path, err)
		os.Exit(1)
	}
	defer conn.Close()

	request := `{"jsonrpc":"2.0","id":1,"method":"apply_config","params":{"schema_version":1,"revision":1,"config":` + configJSON + "}}\n"
	if _, err := conn.Write([]byte(request)); err != nil {
		fmt.Fprintf(os.Stderr, "config: write failed: %v\n", err)
		os.Exit(1)
	}

	scanner := bufio.NewScanner(conn)
	for scanner.Scan() {
		line := scanner.Text()
		if !strings.Contains(line, `"id":1`) {
			continue
		}
		if strings.Contains(line, `"error":{`) {
			fmt.Fprintf(os.Stderr, "config rejected: %s\n", line)
			os.Exit(1)
		}
		return
	}
	if err := scanner.Err(); err != nil {
		fmt.Fprintf(os.Stderr, "config: read failed: %v\n", err)
		os.Exit(1)
	}
	fmt.Fprintln(os.Stderr, "config: connection closed without response")
	os.Exit(1)
}
