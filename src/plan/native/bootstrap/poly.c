/* The seed's parser knows only the constants needed to build itself.
   Extend it for the small musl runtime used to compile TinyCC 0.9.28. */
double ldexp(double d, int n) {
    while (n > 0) { d = d * 2; n--; }
    while (n < 0) { d = d / 2; n++; }
    return d;
}

float strtof(char *a, char **p) { return strtod(a,p); }
long double strtold(char *a, char **p) { return strtod(a,p); }
