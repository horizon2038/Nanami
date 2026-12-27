/* Optional Linux DRM accounting for the application performing readback.
 * Never infer a local engine from the Vulkan or GL device name. */
#ifndef NANAMI_GRAPHICS_ENGINE_H
#define NANAMI_GRAPHICS_ENGINE_H

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef __linux__
#include <dirent.h>
#include <errno.h>

struct engine_client {
    uint64_t id, ns;
    int timed;
};

struct engine_snapshot {
    struct engine_client *clients;
    size_t count;
};

static int engine_value(const char *text, const char *unit, uint64_t *value) {
    text += strspn(text, " \t");
    if (*text < '0' || *text > '9') return 0;
    char *end;
    errno = 0;
    uintmax_t n = strtoumax(text, &end, 10);
    if (errno || n > UINT64_MAX) return 0;
    end += strspn(end, " \t");
    if (strncmp(end, unit, strlen(unit))) return 0;
    end += strlen(unit);
    if (end[strspn(end, " \t\n")]) return 0;
    *value = n;
    return 1;
}

static int engine_client_read(FILE *fp, const char *driver, struct engine_client *client) {
    char *line = NULL, name[64], extra;
    size_t cap = 0;
    int match = 0, identified = 0;
    while (getline(&line, &cap, fp) > 0) {
        if (sscanf(line, "drm-driver: %63s %c", name, &extra) == 1)
            match = !strcmp(driver, name);
        if (!strncmp(line, "drm-client-id:", sizeof("drm-client-id:") - 1))
            identified = engine_value(line + sizeof("drm-client-id:") - 1, "", &client->id);
        if (!strncmp(line, "drm-engine-render:", sizeof("drm-engine-render:") - 1)) {
            if (!engine_value(line + sizeof("drm-engine-render:") - 1, "ns", &client->ns)
                || client->timed) {
                fprintf(stderr, "Invalid DRM render time\n");
                exit(EXIT_FAILURE);
            }
            client->timed = 1;
        }
    }
    free(line);
    return !ferror(fp) && match && identified;
}

static struct engine_snapshot engine_snapshot_read(const char *driver) {
    struct engine_snapshot snapshot = {0};
    DIR *dir = opendir("/proc/self/fdinfo");
    if (!dir) {
        perror("opendir /proc/self/fdinfo");
        exit(EXIT_FAILURE);
    }
    struct dirent *entry;
    for (;;) {
        errno = 0;
        entry = readdir(dir);
        if (!entry) {
            if (errno) {
                perror("readdir /proc/self/fdinfo");
                exit(EXIT_FAILURE);
            }
            break;
        }
        const char *fd = entry->d_name;
        if (!*fd || strspn(fd, "0123456789") != strlen(fd)) continue;
        char path[sizeof("/proc/self/fdinfo/") + 20];
        int n = snprintf(path, sizeof(path), "/proc/self/fdinfo/%s", fd);
        if (n < 0 || (size_t)n >= sizeof(path)) exit(EXIT_FAILURE);
        FILE *fp = fopen(path, "r");
        if (!fp) continue; /* Another thread may have closed this descriptor. */
        struct engine_client sample = {0};
        int ok = engine_client_read(fp, driver, &sample);
        fclose(fp);
        if (!ok) continue;
        size_t i = 0;
        while (i < snapshot.count && snapshot.clients[i].id != sample.id) ++i;
        if (i == snapshot.count) {
            if (i >= SIZE_MAX / sizeof(sample)) exit(EXIT_FAILURE);
            void *list = realloc(snapshot.clients, (i + 1) * sizeof(sample));
            if (!list) exit(EXIT_FAILURE);
            snapshot.clients = list;
            snapshot.count++;
        }
        /* Multiple fds for the same open description share one counter. */
        snapshot.clients[i] = sample;
    }
    closedir(dir);
    return snapshot;
}

static int engine_check_for(struct engine_snapshot *before, const char *target, int finish,
                            const char *role) {
    const char *mode = getenv("NANAMI_CHECK_ENGINE");
    if (!mode) return 1;
    int local = !strcmp(mode, "local");
    int venus = !strcmp(target, "venus-intel");
    if ((!local && (strcmp(mode, "forwarded") || !venus)) || (!venus && strcmp(target, "intel"))) {
        fprintf(stderr, "Invalid engine check %s for %s\n", mode, target);
        return 0;
    }
    const char *driver = venus ? "virtio_gpu" : "i915";
    struct engine_snapshot now = engine_snapshot_read(driver);
    if (!now.count) {
        fprintf(stderr, "No DRM client for %s in /proc/self/fdinfo\n", driver);
        free(before->clients);
        return 0;
    }
    if (!finish) {
        *before = now;
        return 1;
    }
    int found = 0, timed = 0, matched = 0;
    for (size_t i = 0; i < before->count; i++) {
        struct engine_client a = before->clients[i];
        timed |= a.timed;
        for (size_t j = 0; j < now.count; j++) {
            struct engine_client b = now.clients[j];
            timed |= b.timed;
            if (a.id != b.id) continue;
            matched = 1;
            if (local && a.timed && b.timed && b.ns > a.ns) {
                printf("Local DRM driver=%s client=%" PRIu64 " render-ns=%" PRIu64 "%s\n",
                       driver, b.id, b.ns - a.ns, role);
                found = 1;
            } else if (!local && !a.timed && !b.timed) {
                printf("DRM driver=%s client=%" PRIu64 " no local GPU time%s\n",
                       driver, b.id, role);
                found = 1;
            }
        }
    }
    free(before->clients);
    free(now.clients);
    if (local && matched && !timed) {
        /* Dedicated status for the forwarding-path negative control.
         * A missing client, stalled timer or bad pixel must fail separately. */
        fprintf(stderr, "This DRM client reports no local GPU time\n");
        exit(79);
    }
    if (!local && timed) {
        fprintf(stderr, "Unexpected local engine accounting on the forwarding path\n");
        return 0;
    }
    if (!found) fprintf(stderr, "No matching DRM client with %s\n",
                        local ? "increased local GPU time" : "forwarded accounting");
    return found;
}

static int engine_check(struct engine_snapshot *before, const char *target, int finish) {
    return engine_check_for(before, target, finish, "");
}
#endif
#endif
