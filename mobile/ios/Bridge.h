#include <stddef.h>
#include <stdint.h>
int32_t hexu_ui_run_ios(void);
int32_t hexu_ui_ios_connection_kind(const char * _Nonnull url);
void hexu_ui_ios_connect(const char * _Nonnull url, const char * _Nonnull password);
void hexu_ui_ios_keyboard_height(float height);
int32_t hexu_ui_ios_connection_status(char * _Nullable detail_buf, size_t detail_cap);
