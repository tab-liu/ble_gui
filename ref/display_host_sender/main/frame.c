#include "frame.h"

#include "aes/esp_aes.h"
#include "esp_random.h"

static const uint8_t ADV_KEY[16] = {
    'B', 'l', 'u', 'e', 't', 't', 'i', 'B', 'l', 'u', 'e', 't', 'o', 'o', 't', 'h',
};

static void aes_ctr(const uint8_t nonce[2], const uint8_t plain[FRAME_PLAIN_LEN],
                    uint8_t cipher[FRAME_PLAIN_LEN])
{
    esp_aes_context ctx;
    uint8_t stream[16] = {0};
    uint8_t iv[16] = {0};
    size_t offset = 0;

    iv[0] = nonce[0];
    iv[1] = nonce[1];
    esp_aes_init(&ctx);
    esp_aes_setkey(&ctx, ADV_KEY, 128);
    esp_aes_crypt_ctr(&ctx, FRAME_PLAIN_LEN, &offset, iv, stream, plain, cipher);
    esp_aes_free(&ctx);
}

void frame_pack(uint8_t out[FRAME_ADV_LEN], uint8_t record_type,
                const uint8_t plain[FRAME_PLAIN_LEN], bool phone_connected)
{
    uint16_t nonce = (uint16_t)(esp_random() & 0xFFFF);
    /* bit15 连接，bit14/13=2 加密，bit12~0 填 0。未连接 0x4000，已连接 0xC000。 */
    uint16_t prefix = (uint16_t)(2u << 13);
    if (phone_connected) {
        prefix |= 0x8000;
    }
    uint8_t nonce_be[2] = {(uint8_t)(nonce >> 8), (uint8_t)nonce};

    out[0] = 0x02;
    out[1] = 0x01;
    out[2] = 0x06;
    out[3] = 27;
    out[4] = 0xFF;
    out[5] = 0x06;
    out[6] = 0x0F;
    out[7] = (uint8_t)prefix;
    out[8] = (uint8_t)(prefix >> 8);
    out[9] = 0;
    out[10] = 0;
    out[11] = record_type;
    out[12] = nonce_be[0];
    out[13] = nonce_be[1];
    out[14] = ADV_KEY[0];
    aes_ctr(nonce_be, plain, &out[15]);
}
