#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>

static uint32_t expected_case, seen;
static const uint8_t *expected_data, *expected_other;
static size_t expected_other_size, expected_size, expected_align, expected_length, expected_offset;

void expect_case(uint32_t which, const uint8_t *data, const uint8_t *other, size_t other_size,
                 size_t size, size_t align, size_t length, size_t tail_offset) {
    expected_case = which;
    expected_data = data;
    expected_other = other;
    expected_other_size = other_size;
    expected_size = size;
    expected_align = align;
    expected_length = length;
    expected_offset = tail_offset;
}

/* GCC 独立编译观察器，使用自己的调试编译单元。 */
void observe_case(uint32_t which, const uint8_t *data, const uint8_t *other,
                  size_t size, size_t align, size_t length, size_t tail_offset) {
    if (which != expected_case || data != expected_data || other != expected_other ||
        size != expected_size || align != expected_align || length != expected_length ||
        tail_offset != expected_offset) abort();
    ++seen;
}

uint32_t finish_cases(void) { return seen; }

void observe_runtime_layout(const size_t *metadata) { (void)metadata; }
