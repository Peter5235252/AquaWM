//! AquaWM config program in Zig (std.Io Unix socket, no dependencies).
//! Build/run via ./languages/zig/config (it rebuilds when this file changes);
//! edit and save this file for an immediate hot reload.
const std = @import("std");

const CONFIG =
    "{\"gaps\":8,\"mfact\":0.6,\"nmaster\":1,\"workspaces\":4," ++
    "\"layout\":\"dwindle\",\"split_ratio\":0.5,\"terminal\":\"kitty\"," ++
    "\"decorations\":{\"corner_radius\":10,\"border_width\":2," ++
    "\"active_border\":\"#4ea1ff\",\"inactive_border\":\"#3a3a44\"," ++
    "\"shadow\":{\"enabled\":true,\"size\":18,\"opacity\":0.35," ++
    "\"all_windows\":false}}," ++
    "\"animations\":{\"enabled\":true,\"duration_ms\":180," ++
    "\"curve\":\"ease-out\",\"window_close\":true," ++
    "\"border_transition\":true}," ++
    "\"effects\":{\"window_opacity\":1.0,\"inactive_opacity\":1.0}}";

fn socketPath(env: *std.process.Environ.Map, buffer: []u8) ![]const u8 {
    if (env.get("AQUAWM_CONFIG_SOCKET")) |path| {
        if (path.len > 0) return std.fmt.bufPrint(buffer, "{s}", .{path});
    }
    if (env.get("XDG_RUNTIME_DIR")) |runtime| {
        if (runtime.len > 0) {
            return std.fmt.bufPrint(buffer, "{s}/aquawm/config.sock", .{runtime});
        }
    }
    const uid = std.os.linux.getuid();
    return std.fmt.bufPrint(buffer, "/tmp/aquawm-{d}/config.sock", .{uid});
}

pub fn main(init: std.process.Init) !void {
    const io = init.io;
    var path_buffer: [512]u8 = undefined;
    const path = try socketPath(init.environ_map, &path_buffer);
    const address = try std.Io.net.UnixAddress.init(path);
    const stream = try address.connect(io);
    defer stream.close(io);

    var write_buffer: [4096]u8 = undefined;
    var writer = stream.writer(io, &write_buffer);
    const request = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"apply_config\"," ++
        "\"params\":{\"schema_version\":1,\"revision\":1,\"config\":" ++
        CONFIG ++ "}}\n";
    try writer.interface.writeAll(request);
    try writer.interface.flush();

    var read_buffer: [8192]u8 = undefined;
    var reader = stream.reader(io, &read_buffer);
    while (try reader.interface.takeDelimiter('\n')) |line| {
        if (std.mem.indexOf(u8, line, "\"id\":1") == null) continue;
        if (std.mem.indexOf(u8, line, "\"error\":{") != null) {
            std.debug.print("config rejected: {s}\n", .{line});
            std.process.exit(1);
        }
        return;
    }
    std.debug.print("config: connection closed without response\n", .{});
    std.process.exit(1);
}
