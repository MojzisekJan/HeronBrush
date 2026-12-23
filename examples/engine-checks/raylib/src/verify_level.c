// Read the exported file through the same C parser used at runtime.
#include "level.h"
#include <stdio.h>
#include <string.h>
static HeronBrushLevel level;

// Always execute checks, including load calls, even in a release build.
#define REQUIRE(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, #expr); \
        HeronBrushFreeLevel(&level); \
        return 1; \
    } \
} while (0)

int main(int argc, char **argv) {
 // Optional paths are fixtures expected to fail without publishing a partial level.
 for (int i=1; i<argc; i++) {
  REQUIRE(!HeronBrushLoadLevel(argv[i], &level));
  REQUIRE(level.entityCount == 0 && level.textureCount == 0);
  HeronBrushFreeLevel(&level);
 }
 HeronBrushEntity sample = { .propCount = 4, .props = {
   {"float", "zero", "0"}, {"float", "good", "1.25 "},
   {"string", "bad", "unknown"}, {"string", "partial", "50px"}
 }};
 REQUIRE(HeronBrushPropFloat(&sample, "zero", -1.0f) == 0.0f);
 REQUIRE(HeronBrushPropFloat(&sample, "good", -1.0f) == 1.25f);
 REQUIRE(HeronBrushPropFloat(&sample, "bad", -1.0f) == -1.0f);
 REQUIRE(HeronBrushPropFloat(&sample, "partial", -1.0f) == -1.0f);
 REQUIRE(HeronBrushPropFloat(&sample, "missing", -1.0f) == -1.0f);
 REQUIRE(HeronBrushLoadLevel("assets/maps/demo.level", &level));
 int hulls=0, vertices=0, targets=0, properties=0;
 for(int i=0;i<level.entityCount;i++) {
  HeronBrushEntity *e=&level.entities[i];
  targets+=e->targetCount;properties+=e->propCount;
  for(int h=0;h<e->collision.hullCount;h++) {
   hulls++;vertices+=e->collision.hulls[h].vertexCount;
   REQUIRE(e->collision.hulls[h].vertexCount>=4);
  }
 }
 REQUIRE(level.entityCount==48 && hulls==19 && targets==8 && properties==362);
 int demo_entities=level.entityCount;
 HeronBrushFreeLevel(&level);
 REQUIRE(HeronBrushLoadLevel("assets/maps/motion_lab.level", &level));
 REQUIRE(level.entityCount > 0 && level.entities[0].collision.triCount > 4);
 HeronBrushFreeLevel(&level);
 const char *encoded_path = "/tmp/heron-raylib-encoded.level";
 FILE *encoded = fopen(encoded_path, "wb");
 REQUIRE(encoded != NULL);
 fputs("format 3\ntexture old%20wall%2050%25 my%20level_paint/old%20wall.png 64 32\n"
       "entity func%09door d\nsurface 0 old%20wall%2050%25\nprop string front%20title 50%25\nend\n", encoded);
 fclose(encoded);
 REQUIRE(HeronBrushLoadLevel(encoded_path, &level));
 remove(encoded_path);
 REQUIRE(strcmp(level.textures[0].name, "old wall 50%") == 0);
 REQUIRE(strcmp(level.textures[0].image, "my level_paint/old wall.png") == 0);
 REQUIRE(level.textures[0].width == 64.0f && level.textures[0].height == 32.0f);
 REQUIRE(strcmp(level.entities[0].classname, "func\tdoor") == 0);
 REQUIRE(strcmp(level.entities[0].surfaces[0].texture, "old wall 50%") == 0);
 REQUIRE(strcmp(HeronBrushGetProp(&level.entities[0], "front title"), "50%25") == 0);
 HeronBrushFreeLevel(&level);
 printf("C reader PASS: entities=%d hulls=%d vertices=%d targets=%d properties=%d\n",
  demo_entities,hulls,vertices,targets,properties);
 return 0;
}
