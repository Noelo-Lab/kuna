namespace nn {
namespace fixture {
extern unsigned transform(unsigned);
__attribute__((visibility("default"))) unsigned twice(unsigned value) {
    return transform(value) * 2;
}
}
}

extern "C" __attribute__((visibility("default"))) unsigned nnMain(unsigned value) {
    return nn::fixture::twice(value) + 3;
}
