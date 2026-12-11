struct node { unsigned long key; unsigned int kind; unsigned int id; unsigned int flag; };
struct node *find(struct node *base, unsigned int kind, unsigned int id);

__attribute__((noinline)) unsigned short flag_s(struct node *base, unsigned int kind, unsigned int id)
{
    struct node *n = find(base, kind, id);
    return n ? n->flag : 2;
}

unsigned short enabled_s(struct node *base, unsigned int id)
{
    return flag_s(base, 1, id);
}

__attribute__((noinline)) unsigned short mix_s(unsigned short seed, unsigned int kind, unsigned int id)
{
    return (seed + kind) ^ id;
}

unsigned short mixed_s(unsigned short seed, unsigned int id)
{
    return mix_s(seed, 1, id);
}
