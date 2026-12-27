/* Rebuild the spelling index using exactly the Android binary shipped in the APK. */
#include <rime_api.h>

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    RimeApi *api = rime_get_api();
    RIME_STRUCT(RimeTraits, traits);
    traits.shared_data_dir = argv[1];
    traits.user_data_dir = argv[2];
    traits.staging_dir = argv[3];
    traits.prebuilt_data_dir = argv[3];
    traits.log_dir = "";
    traits.app_name = "rime.relay_compile";
    api->setup(&traits);
    api->deployer_initialize(&traits);
    int ok = api->deploy();
    api->finalize();
    return !ok;
}
