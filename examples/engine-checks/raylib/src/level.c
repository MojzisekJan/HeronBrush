#include "level.h"

#include <errno.h>
#include <limits.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// Pulls the next whitespace-delimited token off `*cursor`, advancing it and
// terminating the token in place. NULL at end of line.
static char *word(char **cursor) {
    if (!*cursor) return NULL;
    while (**cursor == ' ' || **cursor == '\t') (*cursor)++;
    if (**cursor == '\0') return NULL;
    char *start = *cursor;
    while (**cursor && **cursor != ' ' && **cursor != '\t') (*cursor)++;
    if (**cursor) {
        **cursor = '\0';
        (*cursor)++;
    }
    return start;
}

static int hex(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

// The next token as a name. From format 3 on, a name keeps its spaces, control
// characters and percent signs as %XX; earlier files hold it as it is.
static char *name(char **cursor, int format) {
    char *start = word(cursor);
    if (!start || format < 3) return start;
    char *out = start;
    for (const char *in = start; *in; out++) {
        int high = in[0] == '%' ? hex(in[1]) : -1;
        int low = high >= 0 ? hex(in[2]) : -1;
        if (low >= 0) {
            *out = (char)(high * 16 + low);
            in += 3;
        } else {
            *out = *in++;
        }
    }
    *out = '\0';
    return start;
}

// Whatever is left, leading blank trimmed, trailing newline already gone.
static const char *rest(char *cursor) {
    if (!cursor) return "";
    while (*cursor == ' ' || *cursor == '\t') cursor++;
    return cursor;
}

static void copy(char *dst, const char *src, size_t cap) {
    if (!src) src = "";
    strncpy(dst, src, cap - 1);
    dst[cap - 1] = '\0';
}

static void readn(char **cursor, float *out, int n) {
    for (int i = 0; i < n; i++) {
        char *w = word(cursor);
        out[i] = w ? (float)atof(w) : 0.0f;
    }
}

static void read3(char **cursor, float out[3]) { readn(cursor, out, 3); }

// Capacities are only needed while loading the current entity. Grow in
// batches, so an exported mesh does not reallocate for every triangle.
static void *grow(void *items, int *capacity, size_t stride) {
    if (*capacity > INT_MAX / 2) return NULL;
    int next = *capacity ? *capacity * 2 : 4;
    if ((size_t)next > SIZE_MAX / stride) return NULL;
    void *result = realloc(items, (size_t)next * stride);
    if (result) *capacity = next;
    return result;
}

static bool append_floats(float **buf, int *count, int *capacity, char **cursor, int n) {
    if (*count == *capacity) {
        float *grown = grow(*buf, capacity, n * sizeof(float));
        if (!grown) return false;
        *buf = grown;
    }
    readn(cursor, *buf + (size_t)(*count) * n, n);
    (*count)++;
    return true;
}

bool HeronBrushLoadLevel(const char *path, HeronBrushLevel *level) {
    memset(level, 0, sizeof(*level));

    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "heron_brush: cannot open %s\n", path);
        return false;
    }

    int triCapacity = 0, boxCapacity = 0, hullCapacity = 0, vertexCapacity = 0;
    HeronBrushHull *openHull = NULL;
    char line[1024];
    char *key;
    HeronBrushEntity *e = NULL; // the open record, or NULL in the header

    while (fgets(line, sizeof(line), f)) {
        line[strcspn(line, "\r\n")] = '\0';
        char *cursor = line;
        key = word(&cursor);
        if (!key || key[0] == '#') continue;

        if (openHull && strcmp(key, "chv") != 0 && strcmp(key, "chend") != 0)
            goto incomplete;
        if (strcmp(key, "end") == 0) {
            e = NULL;
            continue;
        }

        if (strcmp(key, "entity") == 0) {
            if (level->entityCount >= HERON_BRUSH_MAX_ENTITIES) {
                fprintf(stderr, "heron_brush: more than %d entities, raise HERON_BRUSH_MAX_ENTITIES\n",
                        HERON_BRUSH_MAX_ENTITIES);
                goto fail;
            }
            triCapacity = boxCapacity = hullCapacity = 0;
            e = &level->entities[level->entityCount++];
            e->scale[0] = e->scale[1] = e->scale[2] = 1.0f;
            copy(e->classname, name(&cursor, level->format), HERON_BRUSH_MAX_NAME);
            copy(e->name, name(&cursor, level->format), HERON_BRUSH_MAX_NAME);
            continue;
        }

        if (!e) {
            // Header keys.
            if (strcmp(key, "format") == 0) level->format = atoi(rest(cursor));
            else if (strcmp(key, "name") == 0) copy(level->name, rest(cursor), HERON_BRUSH_MAX_NAME);
            else if (strcmp(key, "scale") == 0) level->scale = (float)atof(rest(cursor));
            else if (strcmp(key, "texture") == 0) {
                if (level->textureCount >= HERON_BRUSH_MAX_TEXTURES) goto capacity;
                HeronBrushTexture *t = &level->textures[level->textureCount++];
                copy(t->name, name(&cursor, level->format), HERON_BRUSH_MAX_NAME);
                const char *img = name(&cursor, level->format);
                copy(t->image, (img && strcmp(img, "-") != 0) ? img : "", HERON_BRUSH_MAX_VALUE);
                char *w = word(&cursor);
                t->width = w ? (float)atof(w) : 0.0f;
                w = word(&cursor);
                t->height = w ? (float)atof(w) : 0.0f;
            }
            continue;
        }

        // Entity keys.
        if (strcmp(key, "solid") == 0) e->solid = atoi(rest(cursor)) != 0;
        else if (strcmp(key, "mesh") == 0) copy(e->mesh, rest(cursor), HERON_BRUSH_MAX_VALUE);
        else if (strcmp(key, "pos") == 0) read3(&cursor, e->pos);
        else if (strcmp(key, "rot") == 0) read3(&cursor, e->rot);
        else if (strcmp(key, "scale") == 0) read3(&cursor, e->scale);
        else if (strcmp(key, "surface") == 0) {
            if (e->surfaceCount >= HERON_BRUSH_MAX_SURFACES) goto capacity;
            HeronBrushSurface *s = &e->surfaces[e->surfaceCount++];
            char *w = word(&cursor);
            s->primitive = w ? atoi(w) : 0;
            copy(s->texture, name(&cursor, level->format), HERON_BRUSH_MAX_NAME);
        } else if (strcmp(key, "collision") == 0) {
            const char *kind = word(&cursor);
            if (kind && strcmp(kind, "trimesh") == 0) e->collision.kind = HERON_BRUSH_COLLISION_TRIMESH;
            else if (kind && strcmp(kind, "convex") == 0) e->collision.kind = HERON_BRUSH_COLLISION_CONVEX;
            char *w = word(&cursor);
            e->collision.mesh = w ? atoi(w) : 0;
            w = word(&cursor);
            e->collision.parts = w ? atoi(w) : 0;
            w = word(&cursor);
            e->collision.sensor = w && strcmp(w, "sensor") == 0;
        } else if (strcmp(key, "ctri") == 0) {
            if (!append_floats(&e->collision.tris, &e->collision.triCount, &triCapacity,
                               &cursor, 9)) goto allocation;
        } else if (strcmp(key, "chull") == 0) {
            if (e->collision.hullCount == hullCapacity) {
                HeronBrushHull *grown = grow(e->collision.hulls, &hullCapacity, sizeof(*grown));
                if (!grown) goto allocation;
                e->collision.hulls = grown;
            }
            openHull = &e->collision.hulls[e->collision.hullCount++];
            *openHull = (HeronBrushHull){ .expectedCount = atoi(rest(cursor)) };
            vertexCapacity = 0;
        } else if (strcmp(key, "chv") == 0) {
            if (!openHull || openHull->vertexCount >= openHull->expectedCount) goto incomplete;
            if (!append_floats(&openHull->vertices, &openHull->vertexCount, &vertexCapacity,
                               &cursor, 3)) goto allocation;
        } else if (strcmp(key, "chend") == 0) {
            if (!openHull || openHull->vertexCount != openHull->expectedCount) goto incomplete;
            openHull = NULL;
        } else if (strcmp(key, "cbox") == 0) {
            if (!append_floats(&e->collision.boxes, &e->collision.boxCount, &boxCapacity,
                               &cursor, 6)) goto allocation;
        } else if (strcmp(key, "tag") == 0) {
            if (e->tagCount >= HERON_BRUSH_MAX_TAGS) goto capacity;
            copy(e->tags[e->tagCount++], rest(cursor), HERON_BRUSH_MAX_NAME);
        } else if (strcmp(key, "target") == 0) {
            if (e->targetCount >= HERON_BRUSH_MAX_TARGETS) goto capacity;
            copy(e->targets[e->targetCount++], rest(cursor), HERON_BRUSH_MAX_NAME);
        } else if (strcmp(key, "prop") == 0) {
            if (e->propCount >= HERON_BRUSH_MAX_PROPS) goto capacity;
            HeronBrushProp *p = &e->props[e->propCount++];
            copy(p->type, word(&cursor), sizeof(p->type));
            copy(p->key, name(&cursor, level->format), HERON_BRUSH_MAX_NAME);
            copy(p->value, rest(cursor), HERON_BRUSH_MAX_VALUE);
        }
        // group, scene: parsed past, unused by this viewer.
    }

    if (ferror(f)) {
        fprintf(stderr, "heron_brush: error reading %s\n", path);
        goto fail;
    }
    if (openHull) goto incomplete;
    if (level->format <= 0) {
        fprintf(stderr, "heron_brush: %s has no format line, is it a level file?\n", path);
        goto fail;
    }
    if (level->format > 3) {
        fprintf(stderr, "heron_brush: %s is format %d, this reader knows 3\n", path, level->format);
        goto fail;
    }
    fclose(f);
    return true;

capacity:
    fprintf(stderr, "heron_brush: too many %s records in %s\n", key, path);
    goto fail;
allocation:
    fprintf(stderr, "heron_brush: cannot allocate collision geometry for %s\n", path);
    goto fail;
incomplete:
    fprintf(stderr, "heron_brush: incomplete convex hull in %s\n", path);
fail:
    fclose(f);
    HeronBrushFreeLevel(level);
    level->entityCount = level->textureCount = 0;
    return false;
}

void HeronBrushFreeLevel(HeronBrushLevel *level) {
    for (int i = 0; i < level->entityCount; i++) {
        free(level->entities[i].collision.tris);
        free(level->entities[i].collision.boxes);
        for (int h = 0; h < level->entities[i].collision.hullCount; h++)
            free(level->entities[i].collision.hulls[h].vertices);
        free(level->entities[i].collision.hulls);
        level->entities[i].collision.hulls = NULL;
        level->entities[i].collision.hullCount = 0;
        level->entities[i].collision.tris = NULL;
        level->entities[i].collision.boxes = NULL;
    }
}

const char *HeronBrushGetProp(const HeronBrushEntity *entity, const char *key) {
    for (int i = 0; i < entity->propCount; i++) {
        if (strcmp(entity->props[i].key, key) == 0) return entity->props[i].value;
    }
    return NULL;
}

float HeronBrushPropFloat(const HeronBrushEntity *entity, const char *key, float fallback) {
    const char *v = HeronBrushGetProp(entity, key);
    if (!v || !v[0]) return fallback;
    char *end;
    errno = 0;
    float result = strtof(v, &end);
    if (end == v || errno == ERANGE || !isfinite(result)) return fallback;
    return *rest(end) ? fallback : result;
}

bool HeronBrushHasTag(const HeronBrushEntity *entity, const char *tag) {
    for (int i = 0; i < entity->tagCount; i++) {
        if (strcmp(entity->tags[i], tag) == 0) return true;
    }
    return false;
}

const HeronBrushEntity *HeronBrushFindEntity(const HeronBrushLevel *level, const char *name) {
    for (int i = 0; i < level->entityCount; i++) {
        if (strcmp(level->entities[i].name, name) == 0) return &level->entities[i];
    }
    return NULL;
}

bool HeronBrushIsMoverClass(const char *classname) {
    return strcmp(classname, "func_door") == 0 ||
           strcmp(classname, "fps_key_door") == 0 ||
           strcmp(classname, "fps_lift") == 0;
}
