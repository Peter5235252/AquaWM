#!/usr/bin/env perl
# AquaWM config program in Perl (core modules only, direct Unix socket).
# Edit and save this file to hot-reload immediately.

use strict;
use warnings;
use IO::Socket::UNIX;
use JSON::PP qw(encode_json decode_json);

my %config = (
    gaps        => 8,
    mfact       => 0.6,
    nmaster     => 1,
    workspaces  => 4,
    layout      => 'dwindle',
    split_ratio => 0.5,
    terminal    => 'kitty',
    decorations => {
        corner_radius   => 10,
        border_width    => 2,
        active_border   => '#4ea1ff',
        inactive_border => '#3a3a44',
        shadow          => {
            enabled     => JSON::PP::true,
            size        => 18,
            opacity     => 0.35,
            all_windows => JSON::PP::false,
        },
    },
    animations => {
        enabled           => JSON::PP::true,
        duration_ms       => 180,
        curve             => 'ease-out',
        window_close      => JSON::PP::true,
        border_transition => JSON::PP::true,
    },
    effects => {
        window_opacity   => 1.0,
        inactive_opacity => 1.0,
    },
);

sub socket_path {
    return $ENV{AQUAWM_CONFIG_SOCKET}
        if defined $ENV{AQUAWM_CONFIG_SOCKET} && length $ENV{AQUAWM_CONFIG_SOCKET};
    return "$ENV{XDG_RUNTIME_DIR}/aquawm/config.sock"
        if defined $ENV{XDG_RUNTIME_DIR} && length $ENV{XDG_RUNTIME_DIR};
    my $uid = $>;
    return "/tmp/aquawm-$uid/config.sock";
}

my $path = socket_path();
my $sock = IO::Socket::UNIX->new(Type => SOCK_STREAM, Peer => $path)
    or die "config: cannot connect to $path: $!\n";

my $request = encode_json({
    jsonrpc => '2.0',
    id      => 1,
    method  => 'apply_config',
    params  => {
        schema_version => 1,
        revision       => 1,
        config         => \%config,
    },
});
print {$sock} "$request\n" or die "config: write failed: $!\n";

while (my $line = <$sock>) {
    next unless $line =~ /\S/;
    my $message = decode_json($line);
    next unless defined $message->{id} && $message->{id} == 1;
    if (defined $message->{error}) {
        print STDERR encode_json($message->{error}), "\n";
        exit 1;
    }
    exit 0;
}
print STDERR "config: connection closed without response\n";
exit 1;
