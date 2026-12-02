package com.unigate.app.vpn

/**
 * Fail-closed wrapper around `VpnService.protect(int)`.
 *
 * libbox calls `autoDetectInterfaceControl` for every outgoing socket of the Go core.
 * When the platform returns false the socket stays bound to the tunnel interface, so
 * traffic would be routed back into our own TUN instead of leaving through the
 * underlying network. Throwing makes the Go core fail that dial (gomobile turns the
 * Java exception into a Go error) instead of silently recapturing the socket.
 *
 * [onProtected] runs only after the platform accepted [fd]; the descriptor must not be
 * used otherwise.
 */
internal inline fun <T> withProtectedSocket(
    fd: Int,
    protect: (Int) -> Boolean,
    onProtected: () -> T,
): T {
    if (!protect(fd)) throw SocketProtectionException()
    return onProtected()
}

/** Fixed, non-sensitive failure: carries no descriptor, address or profile data. */
internal class SocketProtectionException :
    IllegalStateException("VPN socket protection was rejected by the platform")
