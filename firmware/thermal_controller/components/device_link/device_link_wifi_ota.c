#include "device_link_internal.h"

#include <net/if.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>

#include "esp_event.h"
#include "esp_http_server.h"
#include "esp_image_format.h"
#include "esp_ota_ops.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/event_groups.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "lwip/sockets.h"

#define OTA_HTTP_URI "/api/v1/ota"
#define OTA_RX_CHUNK_SIZE 4096U
#define OTA_IO_TIMEOUT_SEC 5U
#define OTA_UPLOAD_TIMEOUT_US (120LL * 1000000LL)
#define OTA_AUTH_HEADER_MAX (7U + DEVICE_LINK_OTA_TOKEN_HEX_LEN)
#define WIFI_POLL_MS 1000U
#define WIFI_RETRY_INITIAL_US 1000000LL
#define WIFI_RETRY_MAX_US (30LL * 1000000LL)
#define WIFI_CONNECT_TIMEOUT_US (30LL * 1000000LL)
#define HTTP_RETRY_US (3LL * 1000000LL)

#define WIFI_WORK_DISCONNECTED (1U << 0)
#define WIFI_WORK_RECONFIGURED (1U << 1)
#define WIFI_WORK_STOP (1U << 2)
#define WIFI_WORK_DONE (1U << 3)
#define WIFI_WORK_WAKE_BITS \
    (WIFI_WORK_DISCONNECTED | WIFI_WORK_RECONFIGURED | WIFI_WORK_STOP)

static EventGroupHandle_t s_wifi_events;
static SemaphoreHandle_t s_wifi_config_mutex;
static wifi_config_t s_pending_wifi_config;
static bool s_pending_wifi_config_valid;
static bool s_wifi_initialized;
static bool s_wifi_started;
static bool s_wifi_event_registered;
static bool s_wifi_worker_started;
/* 此状态仅由串行 HTTPD 任务读写，重连时保留。 */
static bool s_ota_reboot_pending;

static bool get_sta_ip(esp_netif_ip_info_t *ip)
{
    return g_device_link_sta_netif != NULL &&
           esp_netif_is_netif_up(g_device_link_sta_netif) &&
           esp_netif_get_ip_info(g_device_link_sta_netif, ip) == ESP_OK &&
           ip->ip.addr != 0U;
}

static bool socket_matches_sta(int sockfd)
{
    esp_netif_ip_info_t ip = {0};
    struct sockaddr_in local = {0};
    socklen_t local_len = sizeof(local);
    return sockfd >= 0 && get_sta_ip(&ip) &&
           getsockname(sockfd, (struct sockaddr *)&local, &local_len) == 0 &&
           local.sin_family == AF_INET && local.sin_addr.s_addr == ip.ip.addr;
}

static void report_wifi_status(bool connected,
                               const esp_netif_ip_info_t *ip_info)
{
    char ipv4[16];
    const char *ipv4_text = NULL;
    if (connected && ip_info != NULL && ip_info->ip.addr != 0U &&
        esp_ip4addr_ntoa(&ip_info->ip, ipv4, (int)sizeof(ipv4)) != NULL) {
        ipv4_text = ipv4;
    }

    if (g_device_link_callbacks.report_wifi_status != NULL) {
        g_device_link_callbacks.report_wifi_status(
            connected && ipv4_text != NULL, ipv4_text,
            g_device_link_callbacks.user_ctx);
    }
}

static esp_err_t send_json_response(httpd_req_t *request, const char *status,
                                    const char *body)
{
    (void)httpd_resp_set_status(request, status);
    (void)httpd_resp_set_type(request, "application/json");
    return httpd_resp_send(request, body, HTTPD_RESP_USE_STRLEN);
}

static esp_err_t respond_upload_error(httpd_req_t *request, const char *status,
                                      const char *error, bool body_unread)
{
    char body[128];
    (void)snprintf(body, sizeof(body),
                   "{\"state\":\"failed\",\"progressPercent\":0,\"error\":\"%s\"}",
                   error);
    if (body_unread) (void)httpd_resp_set_hdr(request, "Connection", "close");
    const esp_err_t response_err = send_json_response(request, status, body);
    /* Do not let HTTPD synchronously drain an unread upload body. */
    if (body_unread || response_err != ESP_OK) return ESP_FAIL;
    return ESP_OK;
}

static bool set_receive_timeout(int sockfd, int64_t timeout_us)
{
    /* 将套接字接收超时向上取整到至少 1 毫秒。 */
    const int64_t timeout_ms = (timeout_us + 999) / 1000;
    const struct timeval timeout = {
        .tv_sec = timeout_ms / 1000,
        .tv_usec = (timeout_ms % 1000) * 1000,
    };
    return setsockopt(sockfd, SOL_SOCKET, SO_RCVTIMEO, &timeout,
                      sizeof(timeout)) == 0;
}

static int receive_image_bytes(httpd_req_t *request, int sockfd,
                               int64_t deadline_us, void *buffer, size_t len)
{
    const int64_t remaining_us = deadline_us - esp_timer_get_time();
    if (remaining_us <= 0) return HTTPD_SOCK_ERR_TIMEOUT;
    if (remaining_us < OTA_IO_TIMEOUT_SEC * 1000000LL &&
        !set_receive_timeout(sockfd, remaining_us)) {
        return HTTPD_SOCK_ERR_FAIL;
    }
    return httpd_req_recv(request, buffer, len);
}

static esp_err_t ota_post_handler(httpd_req_t *request)
{
    size_t body_remaining = request->content_len;
    /* Check this before authorization: a committed slot must never be erased again. */
    if (s_ota_reboot_pending) {
        return respond_upload_error(request, "409 Conflict", "reboot_pending",
                                    body_remaining != 0U);
    }
    const int sockfd = httpd_req_to_sockfd(request);
    if (!socket_matches_sta(sockfd)) {
        return respond_upload_error(request, "503 Service Unavailable",
                                    "wifi_unavailable", body_remaining != 0U);
    }

    const size_t auth_length = httpd_req_get_hdr_value_len(request, "Authorization");
    char authorization[OTA_AUTH_HEADER_MAX + 1U] = {0};
    const bool authorized = auth_length == OTA_AUTH_HEADER_MAX &&
        httpd_req_get_hdr_value_str(request, "Authorization", authorization,
                                    sizeof(authorization)) == ESP_OK &&
        device_link_ble_check_ota_token(authorization, auth_length);
    device_link_secure_zero(authorization, sizeof(authorization));
    if (!authorized) {
        return respond_upload_error(request, "401 Unauthorized", "auth_required",
                                    body_remaining != 0U);
    }

    const int64_t deadline_us = esp_timer_get_time() + OTA_UPLOAD_TIMEOUT_US;
    const size_t image_size = request->content_len;
    esp_ota_handle_t ota_handle = 0;
    uint8_t *buffer = NULL;
    uint8_t first_byte = 0;
    int received = HTTPD_SOCK_ERR_FAIL;
    const char *status = "400 Bad Request";
    const char *error = "image_size";
    if (image_size == 0U) goto failed;
    const esp_partition_t *partition = esp_ota_get_next_update_partition(NULL);
    if (image_size > DEVICE_LINK_OTA_IMAGE_MAX ||
        partition == NULL || image_size > partition->size) {
        status = "413 Payload Too Large";
        goto failed;
    }

    received = receive_image_bytes(request, sockfd, deadline_us, &first_byte, 1U);
    if (received > 0) body_remaining -= (size_t)received;
    if (received != 1) goto receive_failed;
    if (esp_timer_get_time() >= deadline_us) goto timed_out;
    if (first_byte != ESP_IMAGE_HEADER_MAGIC) {
        error = "image_invalid";
        goto failed;
    }

    status = "500 Internal Server Error";
    buffer = malloc(OTA_RX_CHUNK_SIZE);
    if (buffer == NULL) {
        error = "no_memory";
        goto failed;
    }
    /* IDF 6.0.2 在擦除失败前可能已分配 OTA 句柄。 */
    if (esp_ota_begin(partition, image_size, &ota_handle) != ESP_OK) {
        error = "ota_begin";
        goto failed;
    }
    if (esp_ota_write(ota_handle, &first_byte, 1U) != ESP_OK) {
        error = "ota_write";
        goto failed;
    }

    device_link_ota_report(DEVICE_LINK_OTA_RECEIVING, 0, NULL);
    size_t received_total = 1U;
    uint8_t reported_progress = 0;
    while (received_total < image_size) {
        const size_t remaining = image_size - received_total;
        const size_t requested = remaining < OTA_RX_CHUNK_SIZE ? remaining : OTA_RX_CHUNK_SIZE;
        received = receive_image_bytes(request, sockfd, deadline_us, buffer, requested);
        if (received > 0) body_remaining -= (size_t)received;
        if (received <= 0) goto receive_failed;
        if (esp_timer_get_time() >= deadline_us) goto timed_out;
        if (esp_ota_write(ota_handle, buffer, (size_t)received) != ESP_OK) {
            error = "ota_write";
            goto failed;
        }
        received_total += (size_t)received;
        const uint8_t progress = (uint8_t)((received_total * 100U) / image_size);
        if (progress >= reported_progress + 5U || progress == 100U) {
            reported_progress = progress;
            device_link_ota_report(DEVICE_LINK_OTA_RECEIVING, progress, NULL);
        }
    }
    device_link_secure_zero(buffer, OTA_RX_CHUNK_SIZE);
    free(buffer);
    buffer = NULL;

    device_link_ota_report(DEVICE_LINK_OTA_VERIFYING, 100, NULL);
    const esp_err_t verify_err = esp_ota_end(ota_handle);
    ota_handle = 0; /* esp_ota_end releases the handle on both success and failure. */
    if (verify_err != ESP_OK) {
        status = "400 Bad Request";
        error = "image_invalid";
        goto failed;
    }
    if (!socket_matches_sta(sockfd)) {
        status = "503 Service Unavailable";
        error = "wifi_unavailable";
        goto failed;
    }
    if (esp_timer_get_time() >= deadline_us) goto timed_out;
    if (esp_ota_set_boot_partition(partition) != ESP_OK) {
        error = "boot_partition";
        goto failed;
    }

    /* 提交启动槽后立即锁定升级，防止再次擦写。 */
    s_ota_reboot_pending = true;
    device_link_ble_consume_ota_token();
    const bool timeout_restored =
        set_receive_timeout(sockfd, OTA_IO_TIMEOUT_SEC * 1000000LL);
    if (!timeout_restored) (void)httpd_resp_set_hdr(request, "Connection", "close");
    const esp_err_t response_err = send_json_response(request, "200 OK",
        "{\"state\":\"ready\",\"progressPercent\":100,\"error\":null}");
    device_link_ota_report(DEVICE_LINK_OTA_READY, 100, NULL);
    if (response_err != ESP_OK) return response_err;
    return timeout_restored ? ESP_OK : ESP_FAIL;

receive_failed:
    if (received == HTTPD_SOCK_ERR_TIMEOUT || esp_timer_get_time() >= deadline_us) {
        goto timed_out;
    }
    error = "upload_incomplete";
    goto failed;
timed_out:
    status = "408 Request Timeout";
    error = "upload_timeout";
failed:
    if (buffer != NULL) {
        device_link_secure_zero(buffer, OTA_RX_CHUNK_SIZE);
        free(buffer);
    }
    if (ota_handle != 0) (void)esp_ota_abort(ota_handle);
    device_link_ble_release_ota_token();
    device_link_ota_report(DEVICE_LINK_OTA_FAILED, 0, error);
    return respond_upload_error(request, status, error, body_remaining != 0U);
}

static esp_err_t ota_sta_only_session_open(httpd_handle_t server, int sockfd)
{
    (void)server;
    if (!socket_matches_sta(sockfd)) return ESP_FAIL;

    char interface_name[16] = {0};
    if (esp_netif_get_netif_impl_name(g_device_link_sta_netif,
                                      interface_name) != ESP_OK) {
        return ESP_FAIL;
    }
    struct ifreq interface_request = {0};
    (void)strncpy(interface_request.ifr_name, interface_name,
                  sizeof(interface_request.ifr_name) - 1U);
    if (setsockopt(sockfd, SOL_SOCKET, SO_BINDTODEVICE, &interface_request,
                   sizeof(interface_request)) != 0) {
        return ESP_FAIL;
    }
    return ESP_OK;
}

static esp_err_t start_ota_server(httpd_handle_t *server)
{
    httpd_config_t config = HTTPD_DEFAULT_CONFIG();
    config.open_fn = ota_sta_only_session_open;
    config.max_uri_handlers = 2;
    config.max_open_sockets = 2;
    config.stack_size = 9216;
    config.recv_wait_timeout = OTA_IO_TIMEOUT_SEC;
    config.send_wait_timeout = OTA_IO_TIMEOUT_SEC;
    config.lru_purge_enable = true;

    httpd_handle_t handle = NULL;
    esp_err_t err = httpd_start(&handle, &config);
    if (err != ESP_OK) return err;
    const httpd_uri_t ota_uri = {
        .uri = OTA_HTTP_URI,
        .method = HTTP_POST,
        .handler = ota_post_handler,
    };
    err = httpd_register_uri_handler(handle, &ota_uri);
    if (err != ESP_OK) {
        (void)httpd_stop(handle);
        return err;
    }
    *server = handle;
    return ESP_OK;
}

static bool apply_pending_wifi_config(void)
{
    wifi_ap_record_t ap = {0};
    const bool connected = esp_wifi_sta_get_ap_info(&ap) == ESP_OK;
    bool applied = false;
    xSemaphoreTake(s_wifi_config_mutex, portMAX_DELAY);
    if (s_wifi_started && s_pending_wifi_config_valid) {
        if (connected) {
            (void)esp_wifi_disconnect();
        } else if (esp_wifi_set_config(WIFI_IF_STA,
                                       &s_pending_wifi_config) == ESP_OK) {
            device_link_secure_zero(&s_pending_wifi_config,
                                    sizeof(s_pending_wifi_config));
            s_pending_wifi_config_valid = false;
            applied = true;
        }
    }
    xSemaphoreGive(s_wifi_config_mutex);
    return applied;
}

static bool try_wifi_connect(void)
{
    bool connecting = false;
    wifi_config_t saved = {0};
    xSemaphoreTake(s_wifi_config_mutex, portMAX_DELAY);
    if (s_wifi_started && !s_pending_wifi_config_valid &&
        esp_wifi_get_config(WIFI_IF_STA, &saved) == ESP_OK &&
        saved.sta.ssid[0] != '\0') {
        connecting = esp_wifi_connect() == ESP_OK;
    }
    xSemaphoreGive(s_wifi_config_mutex);
    device_link_secure_zero(&saved, sizeof(saved));
    return connecting;
}

static void wifi_worker(void *arg)
{
    (void)arg;
    httpd_handle_t server = NULL;
    uint32_t reported_ipv4 = 0U;
    bool http_start_failed = false;
    bool status_reported = false;
    int64_t http_retry_at_us = 0;
    int64_t reconnect_at_us = 0;
    int64_t connecting_until_us = 0;
    int64_t reconnect_delay_us = WIFI_RETRY_INITIAL_US;

    for (;;) {
        const EventBits_t events = xEventGroupWaitBits(
            s_wifi_events, WIFI_WORK_WAKE_BITS, pdTRUE, pdFALSE,
            pdMS_TO_TICKS(WIFI_POLL_MS));
        if ((events & WIFI_WORK_STOP) != 0U) break;
        const int64_t now = esp_timer_get_time();
        if ((events & WIFI_WORK_DISCONNECTED) != 0U) connecting_until_us = 0;
        if ((events & WIFI_WORK_RECONFIGURED) != 0U) {
            reconnect_at_us = 0;
            connecting_until_us = 0;
            reconnect_delay_us = WIFI_RETRY_INITIAL_US;
        }

        const bool config_applied = apply_pending_wifi_config();
        if (config_applied) {
            reconnect_at_us = 0;
            connecting_until_us = 0;
            reconnect_delay_us = WIFI_RETRY_INITIAL_US;
        }

        esp_netif_ip_info_t ip = {0};
        const bool has_ip = get_sta_ip(&ip);
        const uint32_t ipv4 = has_ip ? ip.ip.addr : 0U;
        if (!status_reported || ipv4 != reported_ipv4) {
            status_reported = true;
            reported_ipv4 = ipv4;
            report_wifi_status(has_ip, has_ip ? &ip : NULL);
        }

        wifi_ap_record_t ap = {0};
        if (has_ip || esp_wifi_sta_get_ap_info(&ap) == ESP_OK) {
            reconnect_at_us = 0;
            connecting_until_us = 0;
            reconnect_delay_us = WIFI_RETRY_INITIAL_US;
        } else if (now >= reconnect_at_us && now >= connecting_until_us) {
            if (try_wifi_connect()) connecting_until_us = now + WIFI_CONNECT_TIMEOUT_US;
            reconnect_at_us = now + reconnect_delay_us;
            reconnect_delay_us *= 2;
            if (reconnect_delay_us > WIFI_RETRY_MAX_US) {
                reconnect_delay_us = WIFI_RETRY_MAX_US;
            }
        }

        /* Retry HTTP server startup independently of future Wi-Fi events. */
        if (has_ip && server == NULL && now >= http_retry_at_us) {
            if (start_ota_server(&server) != ESP_OK) {
                http_retry_at_us = now + HTTP_RETRY_US;
                if (!http_start_failed) {
                    http_start_failed = true;
                    device_link_ota_report(DEVICE_LINK_OTA_FAILED, 0, "http_start");
                }
            } else {
                http_start_failed = false;
            }
        }
    }

    /* WiFi 恢复任务独占 HTTPD 并在注销事件剈先退出。 */
    if (server != NULL) (void)httpd_stop(server);
    report_wifi_status(false, NULL);
    xEventGroupSetBits(s_wifi_events, WIFI_WORK_DONE);
    vTaskDelete(NULL);
}

static void wifi_disconnected_handler(void *arg, esp_event_base_t event_base,
                                      int32_t event_id, void *event_data)
{
    (void)arg;
    (void)event_base;
    (void)event_id;
    (void)event_data;
    xEventGroupSetBits(s_wifi_events, WIFI_WORK_DISCONNECTED);
}

esp_err_t device_link_wifi_start(void)
{
    if (s_wifi_config_mutex == NULL) s_wifi_config_mutex = xSemaphoreCreateMutex();
    if (s_wifi_events == NULL) s_wifi_events = xEventGroupCreate();
    if (s_wifi_config_mutex == NULL || s_wifi_events == NULL) return ESP_ERR_NO_MEM;
    xEventGroupClearBits(s_wifi_events, WIFI_WORK_WAKE_BITS | WIFI_WORK_DONE);

    esp_err_t err = esp_netif_init();
    if (err != ESP_OK && err != ESP_ERR_INVALID_STATE) return err;
    err = esp_event_loop_create_default();
    if (err != ESP_OK && err != ESP_ERR_INVALID_STATE) return err;

    g_device_link_sta_netif = esp_netif_get_handle_from_ifkey("WIFI_STA_DEF");
    if (g_device_link_sta_netif == NULL) {
        g_device_link_sta_netif = esp_netif_create_default_wifi_sta();
        if (g_device_link_sta_netif == NULL) return ESP_ERR_NO_MEM;
    }

    const wifi_init_config_t wifi_config = WIFI_INIT_CONFIG_DEFAULT();
    err = esp_wifi_init(&wifi_config);
    if (err != ESP_OK) return err;
    s_wifi_initialized = true;

    err = esp_wifi_set_storage(WIFI_STORAGE_FLASH);
    if (err != ESP_OK) goto fail;

    err = esp_event_handler_register(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED,
                                     wifi_disconnected_handler, NULL);
    if (err != ESP_OK) goto fail;
    s_wifi_event_registered = true;
    err = esp_wifi_set_mode(WIFI_MODE_STA);
    if (err != ESP_OK) goto fail;
    err = esp_wifi_start();
    if (err != ESP_OK) goto fail;
    s_wifi_started = true;
    if (xTaskCreate(wifi_worker, "device_link_wifi", 4096, NULL, 3, NULL) != pdPASS) {
        err = ESP_ERR_NO_MEM;
        goto fail;
    }
    s_wifi_worker_started = true;
    return ESP_OK;

fail:
    device_link_wifi_stop();
    return err;
}

esp_err_t device_link_wifi_apply_credentials(const char *ssid,
                                               size_t ssid_length,
                                               const char *password,
                                               size_t password_length)
{
    if (ssid == NULL || password == NULL || ssid_length == 0U ||
        ssid_length > sizeof(((wifi_config_t *)0)->sta.ssid) ||
        password_length > sizeof(((wifi_config_t *)0)->sta.password) ||
        memchr(ssid, '\0', ssid_length) != NULL ||
        memchr(password, '\0', password_length) != NULL) {
        return ESP_ERR_INVALID_ARG;
    }

    wifi_config_t config = {0};
    memcpy(config.sta.ssid, ssid, ssid_length);
    memcpy(config.sta.password, password, password_length);
    config.sta.scan_method = WIFI_ALL_CHANNEL_SCAN;
    config.sta.sort_method = WIFI_CONNECT_AP_BY_SIGNAL;

    if (s_wifi_config_mutex == NULL || s_wifi_events == NULL) {
        device_link_secure_zero(&config, sizeof(config));
        return ESP_ERR_INVALID_STATE;
    }
    xSemaphoreTake(s_wifi_config_mutex, portMAX_DELAY);
    if (!s_wifi_started) {
        xSemaphoreGive(s_wifi_config_mutex);
        device_link_secure_zero(&config, sizeof(config));
        return ESP_ERR_INVALID_STATE;
    }
    device_link_secure_zero(&s_pending_wifi_config,
                            sizeof(s_pending_wifi_config));
    memcpy(&s_pending_wifi_config, &config, sizeof(config));
    s_pending_wifi_config_valid = true;
    xSemaphoreGive(s_wifi_config_mutex);
    device_link_secure_zero(&config, sizeof(config));
    xEventGroupSetBits(s_wifi_events, WIFI_WORK_RECONFIGURED);
    return ESP_OK;
}

void device_link_wifi_stop(void)
{
    if (s_wifi_config_mutex == NULL) return;
    xSemaphoreTake(s_wifi_config_mutex, portMAX_DELAY);
    const bool was_started = s_wifi_started;
    s_wifi_started = false;
    device_link_secure_zero(&s_pending_wifi_config,
                            sizeof(s_pending_wifi_config));
    s_pending_wifi_config_valid = false;
    xSemaphoreGive(s_wifi_config_mutex);

    if (s_wifi_worker_started) {
        xEventGroupSetBits(s_wifi_events, WIFI_WORK_STOP);
        (void)xEventGroupWaitBits(s_wifi_events, WIFI_WORK_DONE,
                                  pdTRUE, pdTRUE, portMAX_DELAY);
        s_wifi_worker_started = false;
    }
    if (s_wifi_event_registered) {
        (void)esp_event_handler_unregister(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED,
                                           wifi_disconnected_handler);
        s_wifi_event_registered = false;
    }
    if (was_started) (void)esp_wifi_stop();
    if (s_wifi_initialized) {
        (void)esp_wifi_deinit();
        s_wifi_initialized = false;
    }
}
