namespace api { void record(int, int); }
extern "C" int forward(int x, int y)
{
    api::record(x, y);
    return y + 3;
}
