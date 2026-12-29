/*
 * The native libcurl connection cache for ONE guarded direct source.
 * macOS uses its system library; the explicit Windows developer candidate
 * uses a separately pinned static Schannel-only profile. URL policy, range
 * totals, identity and room lifecycle remain owned by Rust.
 * Fixed typed C calls, no general fetch or runtime library discovery.
 */
#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
#if !defined(MP_WINDOWS_MINIMAL_CURL) || !defined(CURL_STATICLIB)
#error Windows native range client requires the reviewed static profile
#endif
#endif
#include <curl/curl.h>
#include <stdint.h>
#include <stdlib.h>
#include <stddef.h>
#include <string.h>
#if !defined(_WIN32)
#include <arpa/inet.h>
#include <sys/socket.h>
#else
#if LIBCURL_VERSION_NUM != 0x081800
#error Windows native range client requires curl 8.24.0
#endif
#endif

typedef int (*mp_cancelled)(const void *);

typedef struct {
    unsigned char *headers;
    size_t headers_cap, headers_len;
    unsigned char *body;
    size_t body_cap, body_len;
    long status;
    int deliberate_stop, bound_error;
    const void *cancel;
    mp_cancelled is_cancelled;
    int address_family;
    unsigned char address[16];
    uint16_t port;
} mp_transfer;

static size_t safe_len(size_t size, size_t count) {
    if (size && count > SIZE_MAX / size) return 0;
    return size * count;
}

static size_t header_cb(char *data, size_t size, size_t count, void *userdata) {
    mp_transfer *t = userdata;
    size_t n = safe_len(size, count);
    if (!n || n > t->headers_cap - t->headers_len) {
        t->bound_error = 1;
        return 0;
    }
    memcpy(t->headers + t->headers_len, data, n);
    t->headers_len += n;
    // Curl delivers complete header lines, including interim status lines.
    // The immutable Rust parser independently verifies every final header.
    if (n >= 12 && memcmp(data, "HTTP/", 5) == 0) {
        const char *space = memchr(data, ' ', n);
        if (space && data + n - space >= 4 &&
            space[1] >= '0' && space[1] <= '9' &&
            space[2] >= '0' && space[2] <= '9' &&
            space[3] >= '0' && space[3] <= '9') {
            t->status = (space[1]-'0')*100 + (space[2]-'0')*10 + space[3]-'0';
        }
    }
    return n;
}

static size_t body_cb(char *data, size_t size, size_t count, void *userdata) {
    mp_transfer *t = userdata;
    size_t n = safe_len(size, count);
    if (!n) return 0;
    // Redirects/errors have no useful body. 200 is only a classification
    // prefix. Never drain an unbounded response merely to reuse a socket.
    size_t limit = t->status == 206 ? t->body_cap : (t->status == 200 ? 512 : 0);
    if (limit > t->body_cap) limit = t->body_cap;
    if (t->body_len > limit) { t->bound_error = 1; return 0; }
    size_t remaining = limit - t->body_len;
    if (n > remaining) {
        if (t->status == 206) { t->bound_error = 1; return 0; }
        if (remaining) memcpy(t->body + t->body_len, data, remaining);
        t->body_len += remaining;
        t->deliberate_stop = 1;
        return 0;
    }
    memcpy(t->body + t->body_len, data, n);
    t->body_len += n;
    return n;
}

// The DNS override is not our only guard: prevent any newly opened socket
// from addressing a different IP or port, before it can connect. Reused
// sockets are scoped to one still-validated target and reset on pin change.
static curl_socket_t socket_cb(void *userdata, curlsocktype purpose,
                               struct curl_sockaddr *address) {
    mp_transfer *t = userdata;
    if (purpose != CURLSOCKTYPE_IPCXN || address->family != t->address_family ||
        t->is_cancelled(t->cancel)) return CURL_SOCKET_BAD;
    if (address->family == AF_INET && address->addrlen >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *v4 = (const void *)&address->addr;
        if (ntohs(v4->sin_port) != t->port ||
            memcmp(&v4->sin_addr, t->address, 4) != 0) return CURL_SOCKET_BAD;
    } else if (address->family == AF_INET6 && address->addrlen >= sizeof(struct sockaddr_in6)) {
        const struct sockaddr_in6 *v6 = (const void *)&address->addr;
        if (ntohs(v6->sin6_port) != t->port || v6->sin6_scope_id != 0 ||
            memcmp(&v6->sin6_addr, t->address, 16) != 0) return CURL_SOCKET_BAD;
    } else return CURL_SOCKET_BAD;
    return socket(address->family, address->socktype, address->protocol);
}

static int progress_cb(void *userdata, curl_off_t a, curl_off_t b,
                       curl_off_t c, curl_off_t d) {
    (void)a; (void)b; (void)c; (void)d;
    mp_transfer *t = userdata;
    return t->is_cancelled(t->cancel) ? 1 : 0;
}

#if defined(_WIN32)
// Corroborate the independently verified static build profile at runtime.
// This is not a substitute for the signed source/hash/CMake/link receipt.
// Never select a different TLS backend or wider protocol set on failure.
static int windows_static_profile(void) {
    const curl_version_info_data *info = curl_version_info(CURLVERSION_NOW);
    if (!info || info->version_num != LIBCURL_VERSION_NUM || !info->ssl_version ||
        strncmp(info->ssl_version, "Schannel", 8) != 0 ||
        (info->ssl_version[8] != '\0' && info->ssl_version[8] != '/') ||
        !(info->features & CURL_VERSION_SSL) || !(info->features & CURL_VERSION_IPV6) ||
        (info->features & (CURL_VERSION_HTTP2 | CURL_VERSION_HTTP3 |
                           CURL_VERSION_LIBZ | CURL_VERSION_BROTLI |
                           CURL_VERSION_ZSTD | CURL_VERSION_PSL)) ||
        !info->protocols) return 0;
    int http = 0, https = 0;
    for (const char *const *p = info->protocols; *p; ++p) {
        if (strcmp(*p, "http") == 0) ++http;
        else if (strcmp(*p, "https") == 0) ++https;
        else return 0;
    }
    return http == 1 && https == 1;
}
#endif
// Rust invokes this once with OnceLock; no per-source global cleanup while
// another source or platform framework may still be using libcurl.
int mp_direct_http_global_init(void) {
    if (curl_global_init(CURL_GLOBAL_DEFAULT) != CURLE_OK) return 0;
#if defined(_WIN32)
    return windows_static_profile();
#else
    return 1;
#endif
}
// The multi handle retains the connection cache for this single guarded source.
// Polling it with a short maximum lets the owner retire a completely idle transfer
// without waiting for libcurl's normally infrequent idle progress callback.
typedef struct { CURL *easy; CURLM *multi; } mp_source_client;
void mp_direct_http_free(void *handle) {
    mp_source_client *client = handle;
    if (!client) return;
    if (client->easy) curl_easy_cleanup(client->easy);
    if (client->multi) curl_multi_cleanup(client->multi);
    free(client);
}
void *mp_direct_http_new(void) {
    mp_source_client *client = calloc(1, sizeof(*client));
    if (!client) return NULL;
    client->easy = curl_easy_init();
    client->multi = curl_multi_init();
    if (!client->easy || !client->multi ||
        curl_multi_setopt(client->multi, CURLMOPT_MAXCONNECTS, 1L) != CURLM_OK) {
        mp_direct_http_free(client); return NULL;
    }
    return client;
}
static CURLcode perform_until_retired(mp_source_client *client, mp_transfer *transfer) {
    CURLcode result = CURLE_FAILED_INIT;
    if (curl_multi_add_handle(client->multi, client->easy) != CURLM_OK) return result;
    int running = 0;
    for (;;) {
        if (transfer->is_cancelled(transfer->cancel)) { result = CURLE_ABORTED_BY_CALLBACK; break; }
        if (curl_multi_perform(client->multi, &running) != CURLM_OK) break;
        if (!running) {
            int pending = 0;
            CURLMsg *message;
            while ((message = curl_multi_info_read(client->multi, &pending)) != NULL)
                if (message->msg == CURLMSG_DONE && message->easy_handle == client->easy)
                    result = message->data.result;
            break;
        }
        int events = 0;
        if (curl_multi_poll(client->multi, NULL, 0, 80, &events) != CURLM_OK) break;
    }
    if (curl_multi_remove_handle(client->multi, client->easy) != CURLM_OK) return CURLE_FAILED_INIT;
    return result;
}

// Return 0 for a complete/explicitly truncated classification response;
// 1 for transport failure, 2 for budget violation, 3 for cancellation.
// No raw curl messages or URLs ever leave this boundary.
int mp_direct_http_range(void *handle, const char *url, const char *resolve,
                         const char *address, uint16_t port,
                         const char *range, const char *if_match,
                         unsigned char *headers, size_t headers_cap, size_t *headers_len,
                         unsigned char *body, size_t body_cap, size_t *body_len,
                         int timeout_ms, const void *cancel, mp_cancelled is_cancelled) {
    mp_source_client *client = handle;
    CURL *curl = client->easy;
    mp_transfer transfer = {
        .headers = headers, .headers_cap = headers_cap,
        .body = body, .body_cap = body_cap, .cancel = cancel,
        .is_cancelled = is_cancelled, .port = port
    };
    struct curl_slist *pins = NULL, *request_headers = NULL, *added = NULL;
    CURLcode done = CURLE_FAILED_INIT;
    *headers_len = 0;
    *body_len = 0;
    if (is_cancelled(cancel)) return 3;
    if (inet_pton(AF_INET, address, transfer.address) == 1) transfer.address_family = AF_INET;
    else if (inet_pton(AF_INET6, address, transfer.address) == 1) transfer.address_family = AF_INET6;
    else return 1;
    // Reset request-scoped pointers/options but retain the easy handle's one
    // connection cache. Rust destroys the handle before any changed pin/hop.
    curl_easy_reset(curl);
#define SET(k,v) do { if (curl_easy_setopt(curl, (k), (v)) != CURLE_OK) goto finish; } while (0)
    SET(CURLOPT_URL, url);
    SET(CURLOPT_HTTPGET, 1L);
    SET(CURLOPT_RANGE, range);
    SET(CURLOPT_HTTP_VERSION, (long)CURL_HTTP_VERSION_1_1);
    // HTTPS and HTTP only; Rust still permits HTTP solely for the owned
    // fixture. No automatic redirect, origin or authorization decision.
#if defined(_WIN32)
    SET(CURLOPT_PROTOCOLS_STR, "http,https");
    SET(CURLOPT_REDIR_PROTOCOLS_STR, "http,https");
#else
    // Bitmask API works with supported older macOS system libcurl versions.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    SET(CURLOPT_PROTOCOLS, (long)(CURLPROTO_HTTP | CURLPROTO_HTTPS));
    SET(CURLOPT_REDIR_PROTOCOLS, (long)(CURLPROTO_HTTP | CURLPROTO_HTTPS));
#pragma clang diagnostic pop
#endif
    SET(CURLOPT_FOLLOWLOCATION, 0L);
    SET(CURLOPT_MAXREDIRS, 0L);
#if !defined(_WIN32)
    SET(CURLOPT_PROXY, "");
    SET(CURLOPT_NOPROXY, "*");
    SET(CURLOPT_NETRC, (long)CURL_NETRC_IGNORED);
#else
    // The exact Windows profile compiles proxy and netrc out. The pinned
    // curl 8.24.0 setopt implementation does not expose those options.
    // These assertions fail closed if a mismatched build ever exposes
    // them; do not ignore arbitrary setopt errors on either platform.
    if (curl_easy_setopt(curl, CURLOPT_PROXY, "") != CURLE_UNKNOWN_OPTION ||
        curl_easy_setopt(curl, CURLOPT_NOPROXY, "*") != CURLE_UNKNOWN_OPTION ||
        curl_easy_setopt(curl, CURLOPT_NETRC, (long)CURL_NETRC_IGNORED) != CURLE_UNKNOWN_OPTION)
        goto finish;
#endif
    SET(CURLOPT_HTTPAUTH, (long)CURLAUTH_NONE);
    SET(CURLOPT_UNRESTRICTED_AUTH, 0L);
    SET(CURLOPT_SSL_VERIFYPEER, 1L);
    SET(CURLOPT_SSL_VERIFYHOST, 2L);
#if defined(_WIN32)
    // Keep ordinary Schannel chain/name/revocation verification. No native
    // client certificate auto-selection or relaxed revocation options.
    SET(CURLOPT_SSL_OPTIONS, 0L);
    SET(CURLOPT_SSL_SESSIONID_CACHE, 0L);
#endif
    SET(CURLOPT_VERBOSE, 0L);
    if (timeout_ms < 1 || timeout_ms > 7000) goto finish;
    SET(CURLOPT_CONNECTTIMEOUT_MS, (long)(timeout_ms < 3000 ? timeout_ms : 3000));
    SET(CURLOPT_TIMEOUT_MS, (long)timeout_ms);
    SET(CURLOPT_NOSIGNAL, 1L);
    SET(CURLOPT_OPENSOCKETFUNCTION, socket_cb);
    SET(CURLOPT_OPENSOCKETDATA, &transfer);
    SET(CURLOPT_MAXCONNECTS, 1L);
    SET(CURLOPT_HTTP_CONTENT_DECODING, 0L);
    if (resolve) {
        pins = curl_slist_append(NULL, resolve);
        if (!pins) goto finish;
        SET(CURLOPT_RESOLVE, pins);
    }
    request_headers = curl_slist_append(NULL, "Accept-Encoding: identity");
    if (!request_headers) goto finish;
    if (if_match) {
        added = curl_slist_append(request_headers, if_match);
        if (!added) goto finish;
        request_headers = added;
    }
    SET(CURLOPT_HTTPHEADER, request_headers);
    SET(CURLOPT_HEADERFUNCTION, header_cb);
    SET(CURLOPT_HEADERDATA, &transfer);
    SET(CURLOPT_WRITEFUNCTION, body_cb);
    SET(CURLOPT_WRITEDATA, &transfer);
    SET(CURLOPT_NOPROGRESS, 0L);
    SET(CURLOPT_XFERINFOFUNCTION, progress_cb);
    SET(CURLOPT_XFERINFODATA, &transfer);
    done = perform_until_retired(client, &transfer);
finish:
    // All request pointers are dead after this function. Disconnects or
    // revalidation retire this easy handle before another origin is used.
    curl_easy_reset(curl);
    curl_slist_free_all(pins);
    curl_slist_free_all(request_headers);
    *headers_len = transfer.headers_len;
    *body_len = transfer.body_len;
    if (is_cancelled(cancel) || done == CURLE_ABORTED_BY_CALLBACK) return 3;
    if (transfer.bound_error) return 2;
    if (done == CURLE_OK || (done == CURLE_WRITE_ERROR && transfer.deliberate_stop)) return 0;
    return 1;
#undef SET
}
