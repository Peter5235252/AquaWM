#!/usr/bin/env php
<?php
// AquaWM config program in PHP (core stream sockets, no extensions required).
// Edit and save this file to hot-reload immediately.

declare(strict_types=1);

$config = [
    'gaps' => 8,
    'mfact' => 0.6,
    'nmaster' => 1,
    'workspaces' => 4,
    'layout' => 'dwindle',
    'split_ratio' => 0.5,
    'terminal' => 'kitty',
    'decorations' => [
        'corner_radius' => 10,
        'border_width' => 2,
        'active_border' => '#4ea1ff',
        'inactive_border' => '#3a3a44',
        'shadow' => [
            'enabled' => true,
            'size' => 18,
            'opacity' => 0.35,
            'all_windows' => false,
        ],
    ],
    'animations' => [
        'enabled' => true,
        'duration_ms' => 180,
        'curve' => 'ease-out',
        'window_close' => true,
        'border_transition' => true,
    ],
    'effects' => [
        'window_opacity' => 1.0,
        'inactive_opacity' => 1.0,
    ],
];

$path = getenv('AQUAWM_CONFIG_SOCKET');
if ($path === false || $path === '') {
    $runtime = getenv('XDG_RUNTIME_DIR');
    if ($runtime !== false && $runtime !== '') {
        $path = rtrim($runtime, '/') . '/aquawm/config.sock';
    } else {
        $uid = function_exists('posix_getuid') ? posix_getuid() : getmyuid();
        $path = '/tmp/aquawm-' . $uid . '/config.sock';
    }
}

$errno = 0;
$errstr = '';
$sock = @stream_socket_client('unix://' . $path, $errno, $errstr, 5.0);
if ($sock === false) {
    fwrite(STDERR, "config: cannot connect to $path: $errstr\n");
    exit(1);
}

$request = [
    'jsonrpc' => '2.0',
    'id' => 1,
    'method' => 'apply_config',
    'params' => [
        'schema_version' => 1,
        'revision' => 1,
        'config' => $config,
    ],
];
fwrite($sock, json_encode($request, JSON_UNESCAPED_SLASHES) . "\n");

while (($line = fgets($sock)) !== false) {
    if (trim($line) === '') {
        continue;
    }
    $message = json_decode($line, true);
    if (!is_array($message) || ($message['id'] ?? null) !== 1) {
        continue;
    }
    if (isset($message['error'])) {
        fwrite(STDERR, json_encode($message['error']) . "\n");
        fclose($sock);
        exit(1);
    }
    fclose($sock);
    exit(0);
}
fclose($sock);
fwrite(STDERR, "config: connection closed without response\n");
exit(1);
