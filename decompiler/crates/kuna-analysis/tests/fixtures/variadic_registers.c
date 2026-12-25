/* See README.md. */
#include <stdarg.h>

__attribute__((noinline)) int format(int *out, int level, long place, const char *text, va_list values) {
  *out = level + place + text[0] + va_arg(values, int);
  return level;
}

/* Four named parameters; the function reads one of them itself. */
int message(int *out, int level, long place, const char *text, ...) {
  va_list values;
  va_start(values, text);
  int r = format(out, level, place, text, values);
  va_end(values);
  return r + level;
}

__attribute__((noinline)) int format_at(int *out, int level, long place, const char *text, long line, long column,
                                        va_list values) {
  *out = level + place + text[0] + line * column + va_arg(values, int);
  return level;
}

/* Every register holds a named parameter, so the prologue saves none of them. */
int message_at(int *out, int level, long place, const char *text, long line, long column, ...) {
  va_list values;
  va_start(values, column);
  int r = format_at(out, level, place, text, line, column, values);
  va_end(values);
  return r + 1;
}
