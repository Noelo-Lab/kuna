extern int state, level;
extern void stop(void);
extern void use(long);

int local(void)
{
    int s = state;
    if (s == 1 || s == 3)
        return 0;
    stop();
    return level;
}

int kept(long a)
{
    stop();
    if (state == 1 || state == 3)
        return 0;
    use(a);
    return level;
}

int plain(void)
{
    if (state == 1 || state == 3)
        return 0;
    stop();
    return level;
}
