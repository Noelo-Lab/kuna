/* A PE image whose sections are aligned below the 4 KiB page, which loaders
   map with one protection (Wine) or with the protections of the sections that
   share a page merged (ReactOS), so no region's access is its Characteristics.

   zig 0.16.0 (clang and LLD 21.1.8):
     zig cc -target x86_64-windows-gnu -O1 -c -o lowalign_pe.o lowalign_pe.c
     zig lld-link /dll /noentry /nodefaultlib /brepro /align:0x200 \
         /filealign:0x200 /machine:x64 /out:lowalign_pe_x86_64.dll lowalign_pe.o */
static const char message[] = "low alignment";
int counter = 3;
__declspec(dllexport) int bump(int by) { counter += by; return counter + message[0]; }
