// GRAW 2 campaign program.

#include <rex/app/app.h>
#include <rex/app/title_app.h>
#include <rex/logging/log_category.h>
#include <rex/ppc/hook.h>

#include "native_host.h"

#include "generated/campaign/graw2_campaign_init.h"

// Leaving single player mode launches another title on the disc (XamLoaderLaunchTitle, through
// sub_824C7DD0), which the port leaves out: the SDK ends the title and nothing reports it, so the
// window stayed black (#74). The program restarts instead, back at the single player menu.
REX_EXTERN(__imp__sub_824C7DD0);
REX_HOOK_RAW(sub_824C7DD0) {
  REXLOG_INFO("GRAW 2 asked to launch another title: restarting the program");
  rex::app::RequestRestart();
  __imp__sub_824C7DD0(ctx, base);
}

class CampaignApp : public rex::app::TitleApp {
 public:
  CampaignApp() : TitleApp("graw2_campaign", kPPCImageConfig) { grawbox::SetApp(this); }

 protected:
  rex::Result<void> OnConfigure(rex::SettingsRegistry& settings) override {
    if (auto result = settings.Register(grawbox::Settings()); !result) return result;
    return TitleApp::OnConfigure(settings);
  }
};

REX_TITLE_APP(CampaignApp)
