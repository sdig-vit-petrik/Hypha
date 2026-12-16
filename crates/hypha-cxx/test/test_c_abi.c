#include <hypha/hypha_ffi.h>

int main(void)
{
    if (hypha_abi_revision() != HYPHA_ABI_REVISION) {
        return 2;
    }
    size_t count = 7;
    const HyphaStatus status = hypha_publisher_subscriber_count(0, &count);

    if (status != HYPHA_STATUS_INVALID_ARGUMENT) {
        return 1;
    }
    if (count != 7) {
        return 1;
    }
    return 0;
}
