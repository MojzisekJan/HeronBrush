// Read the exported file through the same C parser used at runtime.
#include "level.h"
#include <assert.h>
#include <stdio.h>
static HeronBrushLevel level;
int main(int argc, char **argv) {
 // Optional paths are fixtures expected to fail without publishing a partial level.
 for (int i=1; i<argc; i++) {
  assert(!HeronBrushLoadLevel(argv[i], &level));
  assert(level.entityCount == 0 && level.textureCount == 0);
  HeronBrushFreeLevel(&level);
 }
 HeronBrushEntity sample = { .propCount = 4, .props = {
   {"float", "zero", "0"}, {"float", "good", "1.25 "},
   {"string", "bad", "unknown"}, {"string", "partial", "50px"}
 }};
 assert(HeronBrushPropFloat(&sample, "zero", -1.0f) == 0.0f);
 assert(HeronBrushPropFloat(&sample, "good", -1.0f) == 1.25f);
 assert(HeronBrushPropFloat(&sample, "bad", -1.0f) == -1.0f);
 assert(HeronBrushPropFloat(&sample, "partial", -1.0f) == -1.0f);
 assert(HeronBrushPropFloat(&sample, "missing", -1.0f) == -1.0f);
 assert(HeronBrushLoadLevel("assets/maps/demo.level", &level));
 int hulls=0, vertices=0, targets=0, properties=0;
 for(int i=0;i<level.entityCount;i++) {
  HeronBrushEntity *e=&level.entities[i];
  targets+=e->targetCount;properties+=e->propCount;
  for(int h=0;h<e->collision.hullCount;h++) {
   hulls++;vertices+=e->collision.hulls[h].vertexCount;
   assert(e->collision.hulls[h].vertexCount>=4);
  }
 }
 assert(level.entityCount==48 && hulls==19 && targets==8 && properties==362);
 printf("C reader PASS: entities=%d hulls=%d vertices=%d targets=%d properties=%d\n",
  level.entityCount,hulls,vertices,targets,properties);
 HeronBrushFreeLevel(&level);
 assert(HeronBrushLoadLevel("assets/maps/motion_lab.level", &level));
 assert(level.entityCount > 0 && level.entities[0].collision.triCount > 4);
 HeronBrushFreeLevel(&level);
 return 0;
}
