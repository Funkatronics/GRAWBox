// Scripted controller for unattended tests, as a ReXGlue input driver.
// Build as rexhid-autopilot and select it with --hid.drivers=autopilot. The environment variable
// GRAWBOX_PAD_SCRIPT names the script. Not part of any release.
//
// One event per line, '#' starts a comment, times are seconds since the driver started:
//   <time> <button>[+<button>...] [hold <seconds>]
//   <time> stick <lx> <ly> <rx> <ry> hold <seconds>     -1 to 1
//   <time> trigger <lt> <rt> hold <seconds>             0 to 1
//   <time> release <part>[+<part>...]                   left, right, triggers, buttons or all
//   <time> cancel                                       the live lines before it not begun by then dropped
//                                                       (releases brought forward to it)
//
// Lines that overlap in time are merged: buttons together, the stronger trigger, the latest
// non-zero stick axis. A release lets go of the named parts of every line before it that has begun
// by its time, from its time on (a line set to begin later is not touched), so a stick can be held
// for long and let go the moment it should stop (a zero stick line can't do that: it doesn't
// override a held one). A cancel drops the live file's lines added before it and not begun by its
// time (presses queued for later, when what they were for is done or the run was stopped), not
// the start-up script's. A line due at the cancel's own time counts as begun and is kept: a step's
// last press (cover-exit's Y) can be read in the same 50 ms as the cancel sent after it. To let go
// of those too, a `release all` comes before the cancel (as the console stop sends).
//
// GRAWBOX_PAD_LIVE names a file that is read while the game runs: lines appended to it use the
// same form, with times counted from when the line is read (0 = now). cargo xtask live writes it.

#include <algorithm>
#include <array>
#include <chrono>
#include <cstdlib>
#include <fstream>
#include <map>
#include <memory>
#include <mutex>
#include <sstream>
#include <string>
#include <vector>

#include <rex/driver.h>
#include <rex/driver_context.h>
#include <rex/driver_module.h>
#include <rex/driver_registration.h>
#include <rex/hid/input_driver.h>
#include <rex/hid/pad.h>
#include <rex/module.h>

namespace grawbox::autopilot {

using namespace rex;
using namespace rex::hid;

enum Part : u8 { kLeft = 1, kRight = 2, kTriggers = 4, kButtons = 8 };

struct Event {
  double begin = 0;
  double end = 0;
  PadState state;
  u8 release = 0;  // a release line: the parts it lets go of
  u64 order = 0;   // when it was added: a release acts on lines added before it
  bool cancel = false;  // a cancel line: drops live lines added before it and not begun
  bool live = false;    // from the live file (a cancel leaves the start-up script's lines alone)
};

constexpr PadDeviceID kPad{0x47425831ull};
constexpr double kDefaultHold = 0.15;

u16 ButtonFromName(const std::string& name) {
  static const std::map<std::string, u16> names = {
      {"UP", kPadDPadUp},           {"DOWN", kPadDPadDown},
      {"LEFT", kPadDPadLeft},       {"RIGHT", kPadDPadRight},
      {"START", kPadStart},         {"BACK", kPadBack},
      {"LS", kPadLeftThumb},        {"RS", kPadRightThumb},
      {"LB", kPadLeftShoulder},     {"RB", kPadRightShoulder},
      {"A", kPadA},                 {"B", kPadB},
      {"X", kPadX},                 {"Y", kPadY}};
  const auto found = names.find(name);
  return found == names.end() ? 0 : found->second;
}

i16 Axis(double value) {
  return static_cast<i16>(std::clamp(value, -1.0, 1.0) * 32767.0);
}

u8 Trigger(double value) {
  return static_cast<u8>(std::clamp(value, 0.0, 1.0) * 255.0);
}

bool ParseLine(const std::string& line, Event& event) {
  std::istringstream in(line.substr(0, line.find('#')));
  std::string kind;
  if (!(in >> event.begin >> kind)) {
    return false;
  }
  if (kind == "cancel") {
    std::string extra;
    if (in >> extra) {
      return false;
    }
    event.cancel = true;
    event.end = event.begin;
    return true;
  }
  if (kind == "release") {
    static const std::map<std::string, u8> parts = {{"left", kLeft},         {"right", kRight},
                                                    {"triggers", kTriggers}, {"buttons", kButtons},
                                                    {"all", kLeft | kRight | kTriggers | kButtons}};
    std::string list, extra;
    if (!(in >> list) || (in >> extra)) {
      return false;
    }
    std::istringstream names(list);
    for (std::string name; std::getline(names, name, '+');) {
      const auto found = parts.find(name);
      if (found == parts.end()) {
        return false;
      }
      event.release |= found->second;
    }
    event.end = event.begin;
    return true;
  }
  if (kind == "stick") {
    double lx, ly, rx, ry;
    if (!(in >> lx >> ly >> rx >> ry)) {
      return false;
    }
    event.state.thumb_lx = Axis(lx);
    event.state.thumb_ly = Axis(ly);
    event.state.thumb_rx = Axis(rx);
    event.state.thumb_ry = Axis(ry);
  } else if (kind == "trigger") {
    double left, right;
    if (!(in >> left >> right)) {
      return false;
    }
    event.state.left_trigger = Trigger(left);
    event.state.right_trigger = Trigger(right);
  } else {
    std::istringstream buttons(kind);
    for (std::string name; std::getline(buttons, name, '+');) {
      const u16 bit = ButtonFromName(name);
      if (!bit) {
        return false;
      }
      event.state.buttons |= bit;
    }
  }
  double hold = kDefaultHold;
  if (std::string word; in >> word) {
    if (word != "hold" || !(in >> hold)) {
      return false;
    }
  }
  event.end = event.begin + hold;
  return true;
}

class Driver final : public IInputDriver {
 public:
  std::string_view GetName() const override { return "autopilot"; }

  Result<void> Initialize(IDriverContext&) override {
    start_ = std::chrono::steady_clock::now();
    const char* path = std::getenv("GRAWBOX_PAD_SCRIPT");
    std::ifstream file(path ? path : "");
    for (std::string line; std::getline(file, line);) {
      if (Event event; ParseLine(line, event)) {
        Add(event, 0);
      }
    }
    if (const char* live = std::getenv("GRAWBOX_PAD_LIVE")) {
      live_path_ = live;
    }
    return Ok();
  }

  void Shutdown() override {}
  u64 GetDeviceRevision() const override { return 1; }

  void EnumerateDevices(std::vector<PadDevice>& out) override {
    out.clear();
    PadDevice device;
    device.id = kPad;
    device.name = "GRAWBox autopilot";
    device.info.type = PadType::kX360;
    out.push_back(device);
  }

  Result<PadState> GetDeviceState(PadDeviceID) override {
    const double now =
        std::chrono::duration<double>(std::chrono::steady_clock::now() - start_).count();
    std::lock_guard lock(mutex_);
    ReadLive(now);
    PadState merged;
    for (const Event& event : events_) {
      if (event.release || now < event.begin || now >= event.end) {
        continue;
      }
      u8 released = 0;
      for (const Event& later : events_) {
        if (later.release && later.order > event.order && later.begin >= event.begin &&
            later.begin <= now) {
          released |= later.release;
        }
      }
      if (!(released & kButtons)) {
        merged.buttons |= event.state.buttons;
      }
      if (!(released & kTriggers)) {
        merged.left_trigger = std::max(merged.left_trigger, event.state.left_trigger);
        merged.right_trigger = std::max(merged.right_trigger, event.state.right_trigger);
      }
      if (!(released & kLeft)) {
        if (event.state.thumb_lx) merged.thumb_lx = event.state.thumb_lx;
        if (event.state.thumb_ly) merged.thumb_ly = event.state.thumb_ly;
      }
      if (!(released & kRight)) {
        if (event.state.thumb_rx) merged.thumb_rx = event.state.thumb_rx;
        if (event.state.thumb_ry) merged.thumb_ry = event.state.thumb_ry;
      }
    }
    return merged;
  }

  Result<PadCapabilities> GetDeviceCapabilities(PadDeviceID) override {
    PadCapabilities capabilities;
    capabilities.supported = {0xF3FF, 255, 255, 32767, 32767, 32767, 32767};
    return capabilities;
  }

  Result<void> SetDeviceVibration(PadDeviceID, const PadVibration&) override { return Ok(); }

 private:
  // Takes the complete lines appended to the live file since the last read, at most every 50 ms.
  void ReadLive(double now) {
    if (live_path_.empty() || now - live_checked_ < 0.05) {
      return;
    }
    live_checked_ = now;
    std::ifstream file(live_path_, std::ios::binary);
    if (!file) {
      return;
    }
    file.seekg(0, std::ios::end);
    const std::streamoff size = file.tellg();
    if (size < live_offset_) {
      live_offset_ = 0;  // the file was started over
    }
    if (size == live_offset_) {
      return;
    }
    file.seekg(live_offset_);
    std::string text(static_cast<size_t>(size - live_offset_), '\0');
    file.read(text.data(), static_cast<std::streamsize>(text.size()));
    const size_t complete = text.rfind('\n');
    if (complete == std::string::npos) {
      return;
    }
    live_offset_ += static_cast<std::streamoff>(complete + 1);
    std::erase_if(events_, [now](const Event& event) { return event.end <= now; });
    std::istringstream lines(text.substr(0, complete));
    for (std::string line; std::getline(lines, line);) {
      if (Event event; ParseLine(line, event)) {
        event.begin += now;
        event.end += now;
        event.live = true;
        Add(event, now);
      }
    }
  }

  // The parts a line presses.
  static u8 Parts(const Event& event) {
    const PadState& s = event.state;
    return (s.buttons ? kButtons : 0) | (s.left_trigger || s.right_trigger ? kTriggers : 0) |
           (s.thumb_lx || s.thumb_ly ? kLeft : 0) | (s.thumb_rx || s.thumb_ry ? kRight : 0);
  }

  // A release acts on the lines added and begun before it. In force when added (`now`), one it lets
  // go of whole ends there (and is dropped once past): live walks add a release and a hold at every
  // change of push, and this keeps the list short. Otherwise the release is kept while any line it
  // lets go of lasts, and lets go of them as it is read (GetDeviceState). A cancel drops the live
  // lines queued after it, but a queued release it brings forward to its own time instead: what
  // the release was to let go of has begun and would otherwise be held for its whole hold.
  void Add(Event event, double now) {
    event.order = next_order_++;
    if (event.cancel) {
      for (Event& earlier : events_) {
        if (earlier.live && earlier.begin > event.begin && !earlier.release) {
          earlier.end = earlier.begin;  // never in force; dropped at the next read
        }
      }
      for (Event& earlier : events_) {
        if (earlier.live && earlier.begin > event.begin && earlier.release) {
          earlier.begin = earlier.end = event.begin;
          Apply(earlier, now);
        }
      }
      return;
    }
    if (event.release) {
      Apply(event, now);
    }
    events_.push_back(event);
  }

  // A release on the lines added before it (by order) and begun by its time, as Add says.
  void Apply(Event& release, double now) {
    for (Event& earlier : events_) {
      if (earlier.release || earlier.order > release.order || earlier.begin > release.begin ||
          !(Parts(earlier) & release.release)) {
        continue;
      }
      if (release.begin <= now && !(Parts(earlier) & ~release.release)) {
        earlier.end = std::min(earlier.end, std::max(release.begin, earlier.begin));
      } else {
        release.end = std::max(release.end, earlier.end);
      }
    }
  }

  std::chrono::steady_clock::time_point start_;
  std::mutex mutex_;
  std::vector<Event> events_;
  std::string live_path_;
  std::streamoff live_offset_ = 0;
  double live_checked_ = -1;
  u64 next_order_ = 0;
};

std::unique_ptr<IDriver> CreateDriver() {
  return std::make_unique<Driver>();
}

constexpr std::array<DriverRegistration, 1> kDrivers = {
    DriverRegistration{DriverType::kInput, "autopilot", {}, &CreateDriver}};

class Module final : public IModule, public IDriverModule {
 public:
  REX_MODULE_SERVES(::rex::IDriverModule)

  std::string_view GetName() const override { return "rexhid-autopilot"; }
  Result<void> Connect(IInterfaceFactory&) override { return Ok(); }
  void Disconnect() override {}
  Result<void> Init() override { return Ok(); }
  void Shutdown() override {}
  IInterface* QueryInterface(std::string_view name, u32 version) override {
    return FindModuleInterface<IDriverModule>(*this, name, version);
  }
  std::span<const DriverRegistration> GetDrivers() const override { return kDrivers; }
};

}  // namespace grawbox::autopilot

REX_DECLARE_MODULE(grawbox::autopilot::Module)
