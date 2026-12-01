// GRAW 1 campaign program.

#include <rex/app/app.h>
#include <rex/app/title_app.h>
#include <rex/logging/log_category.h>
#include <rex/ppc/hook.h>

#include "native_host.h"

#include "generated/campaign/graw1_campaign_init.h"

// Leaving campaign mode launches the disc's front end (XamLoaderLaunchTitle, through
// sub_824022C0), which the port leaves out: the SDK ends the title and nothing reports it, so the
// window stayed black (#74). The program restarts instead, back at the campaign menu.
REX_EXTERN(__imp__sub_824022C0);
REX_HOOK_RAW(sub_824022C0) {
  REXLOG_INFO("GRAW 1 asked to launch another title: restarting the program");
  rex::app::RequestRestart();
  __imp__sub_824022C0(ctx, base);
}

class CampaignApp : public rex::app::TitleApp {
 public:
  CampaignApp() : TitleApp("graw1_campaign", kPPCImageConfig) { grawbox::SetApp(this); }

 protected:
  rex::Result<void> OnConfigure(rex::SettingsRegistry& settings) override {
    if (auto result = settings.Register(grawbox::Settings()); !result) return result;
    return TitleApp::OnConfigure(settings);
  }
};

REX_TITLE_APP(CampaignApp)
