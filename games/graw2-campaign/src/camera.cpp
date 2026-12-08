// GRAW 2's camera (title update 0.0.4.1): the field of view and aspect ratio settings.
//
// sub_82351AB8 builds a view's projection, the one drawing and culling use, with
// sub_8232F0D0(matrix, f1 = the camera's field of view, f2 = aspect, f3 = near, f4 = far). The
// camera keeps the field of view at +72 as four times the vertical half angle, in radians (1.5 to
// 1.6 in play; 0x820C5BD4 holds the 0.25). The setting scales the tangent of that half angle, so
// the picture is that much wider and taller and the game's own zooms keep their proportions.
//
// A wider aspect keeps the vertical field of view and widens the horizontal (the view's own, from
// its 1280x720 at +618 / +620, is kept at +600 too). The game still draws 1280x720; the native
// renderer stretches the picture to the aspect when it presents.
//
// The GUI (menus and HUD, one widget system) would come out stretched with it. Its pixel-to-clip
// map is built in sub_8237C410 from 2/1280 and -2/720 and set as c0..c3 by sub_82591FA8; its widgets
// sit at fixed 1280-wide positions (a wider root does not move them). So the map's row for x is
// scaled by 16:9 over the aspect about the middle: menus and HUD keep their shapes in a 16:9 area in
// the centre. World markers are drawn apart from this map and stay on their targets.
#include "generated/campaign/graw2_campaign_init.h"

#include "native_host.h"

#include <rex/ppc/hook.h>

#include <bit>
#include <cmath>
#include <cstring>

const bool grawbox::kTitleWidens = true;

REX_EXTERN(__imp__sub_8232F0D0);
REX_HOOK_RAW(sub_8232F0D0) {
  // Not the tactical map's view (in part of the picture, 768x598, its own aspect) while the native
  // renderer draws and the HUD is not stretched: it keeps its aspect and field of view, and the
  // renderer narrows its viewport instead (SqueezeViewport).
  const bool map = std::fabs(ctx.f2.f64 - 768.0 / 598.0) < 0.01 && grawbox::HudCentered() &&
                   grawbox::NativeDrawing();
  if (static_cast<uint32_t>(ctx.lr) == 0x82351B7C && !map) {
    static const double scale = grawbox::Settings().field_of_view.Get() / 100.0;
    if (scale != 1.0) ctx.f1.f64 = 4.0 * std::atan(std::tan(ctx.f1.f64 * 0.25) * scale);
    static const double aspect = grawbox::AspectRatio();
    if (aspect > 16.0 / 9.0 + 0.01) {
      ctx.f2.f64 = aspect;
      const uint32_t view = ctx.r31.u32;  // sub_82351AB8's, at the call
      const uint32_t bits = __builtin_bswap32(std::bit_cast<uint32_t>(static_cast<float>(aspect)));
      std::memcpy(base + view + 600, &bits, 4);
    }
  }
  __imp__sub_8232F0D0(ctx, base);
}

namespace {
void Store32(uint8_t* base, uint32_t address, uint32_t value) {
  value = __builtin_bswap32(value);
  std::memcpy(base + address, &value, 4);
}
uint32_t Load32(const uint8_t* base, uint32_t address) {
  uint32_t value;
  std::memcpy(&value, base + address, 4);
  return __builtin_bswap32(value);
}
float LoadFloat(const uint8_t* base, uint32_t address) {
  uint32_t value;
  std::memcpy(&value, base + address, 4);
  return std::bit_cast<float>(__builtin_bswap32(value));
}
}  // namespace

// sub_826B4740(node) draws a node of the GUI tree: what it holds (node + 8, through its vtable's
// fifth entry), then its children. The renderer knows each HUD draw by the nodes it is in.
REX_EXTERN(__imp__sub_826B4740);
REX_HOOK_RAW(sub_826B4740) {
  const uint32_t node = ctx.r3.u32;
  // Menus have buttons (vtable 0x820A54C8: the front end's and the pause menu's) or a list (the
  // save games' 0x820A4DE8); the HUD has neither. The renderer's HUD layout leaves menus alone.
  // Only for a node the game draws (its own test: bit 0x80 at +24, +20 not 0xFFF.....), whose item
  // it then calls through.
  const bool drawn = (base[node + 24] & 0x80) && (Load32(base, node + 20) & 0xFFF00000) != 0xFFF00000;
  if (const uint32_t item = drawn ? Load32(base, node + 8) : 0) {
    const uint32_t vtable = Load32(base, item);
    if (vtable == 0x820A54C8 || vtable == 0x820A4DE8) grawbox::GuiMenu();
  }
  grawbox::GuiNode(node, true);
  __imp__sub_826B4740(ctx, base);
  grawbox::GuiNode(node, false);
}

// sub_826B2E90(widget) draws a widget's children; called from 0x826B93BC, the widget is a GUI screen
// (vtable 0x820A45EC). Screens are told apart by the id at screen + 4, the same as GRAW 1's: the
// HUD's three draw through play. The renderer's HUD layout leaves any other screen as the game
// placed it: the training's report dialog (0x322D31F9, its Continue button made the whole frame
// count as a menu) and its opening, before the buttons show.
REX_EXTERN(__imp__sub_826B2E90);
REX_HOOK_RAW(sub_826B2E90) {
  if (static_cast<uint32_t>(ctx.lr) != 0x826B93BC) {
    __imp__sub_826B2E90(ctx, base);
    return;
  }
  // Restores the screen it was called in, should one screen ever draw another.
  thread_local int current = -1;
  const int outer = current;
  const uint32_t id = Load32(base, ctx.r3.u32 + 4);
  current = id == 0xB1676224 || id == 0x0D9413A9 || id == 0x5288795F ? 1 : 0;
  grawbox::GuiScreen(current);
  __imp__sub_826B2E90(ctx, base);
  current = outer;
  grawbox::GuiScreen(outer);
}

REX_EXTERN(__imp__sub_82591FA8);
REX_HOOK_RAW(sub_82591FA8) {
  // SetVertexShaderConstantF(device, start, data, count) from sub_8237C410: the GUI's map.
  static const double aspect = grawbox::AspectRatio();
  if (static_cast<uint32_t>(ctx.lr) == 0x8237C4DC && aspect > 16.0 / 9.0 + 0.01 && grawbox::HudCentered()) {
    const float k = static_cast<float>(16.0 / 9.0 / aspect);
    const uint32_t c0 = ctx.r5.u32;  // on sub_8237C410's stack
    Store32(base, c0, std::bit_cast<uint32_t>(LoadFloat(base, c0) * k));
    Store32(base, c0 + 12, std::bit_cast<uint32_t>(LoadFloat(base, c0 + 12) * k));
  }
  __imp__sub_82591FA8(ctx, base);
}
