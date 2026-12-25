// Three structs named `node`, of which two have the same size. GCC gives each a type unit that
// defines it outside its scope: only the declaration its DW_AT_specification refers to is in the
// namespace or the class. Build (in this directory; g++ 11.4.0, GNU ld 2.38):
//   g++ -O1 -gdwarf-5 -fdebug-types-section -fPIC -ffreestanding -fno-asynchronous-unwind-tables \
//     -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=4096 -Wl,-z,noseparate-code \
//     "-ffile-prefix-map=$PWD=." -o dwarfcrossunit_scope_gcc_x86_64.so dwarfcrossunit_scope.cc
namespace tree {
struct node {
    int left;
    int right;
};
}  // namespace tree

namespace list {
struct node {
    long value;
    int next;
};
}  // namespace list

struct graph {
    struct node {
        short from;
        short to;
        int weight;
    };
};

extern "C" int right_of(tree::node *node) { return node->right; }

extern "C" int next_of(list::node *node) { return node->next; }

extern "C" int to_of(graph::node *node) { return node->to; }
