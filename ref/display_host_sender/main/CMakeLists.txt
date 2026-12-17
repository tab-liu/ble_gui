idf_component_register(
    SRCS "main.c" "frame.c" "adv_display.c" "link.c" "pc_gatt.c" "ff00.c" "host_ota.c"
    INCLUDE_DIRS "."
    REQUIRES nvs_flash bt mbedtls esp_hw_support app_update
)
