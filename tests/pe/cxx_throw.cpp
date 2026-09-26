#include <cstdio>
struct D{~D(){puts("dtor");}};
int main(){ try{ D d; throw 42; }catch(int e){ printf("caught %d\n",e);} puts("done"); return 0;}
