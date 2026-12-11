#!/usr/bin/env python3
"""Build small amd64 Go-ABI functions with synthetic cross-unit Go DWARF."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent
functions = [
    ('fromWord', 'ret', [('p','u64',0)], ['p32']),
    ('narrow', 'ret', [('a','u64',0)], ['u32']),
    ('extend', 'movsbq %al,%rax; ret', [('a','i8',0)], ['i64']),
    ('boolNot', 'xor $1,%al; ret', [('x','bool',0)], ['bool']),
    ('mix', 'addsd %xmm1,%xmm0; cvtsi2sdq %rax,%xmm2; addsd %xmm2,%xmm0; ret', [('x','f64',17),('n','i64',0),('y','f64',18)], ['f64']),
    ('store', 'mov %ebx,(%rax); ret', [('p','p32',0),('v','i32',3)], []),
    ('add', 'lea (%rax,%rbx),%rax; ret', [('a','i64',0),('b','i64',3)], ['i64']),
    ('scale', 'mov (%rax),%rcx; imul %rbx,%rcx; mov %rcx,(%rax); imulq 8(%rax),%rbx; mov %rbx,8(%rax); ret', [('p','ppoint',0),('k','i64',3)], []),
    ('callIdentity', 'call main.fromWord; ret', [('p','u64',0)], ['p32']),
    ('noResult', 'mov %eax,main.state(%rip); ret', [('a','i32',0)], []),
    ('resultOnly', 'mov $42,%eax; ret', [], ['i64']),
    ('badReg', 'ret', [('p','u64',3)], ['u32']),
    ('missingFlag', 'ret', [('p','u64',0)], ['u32']),
    ('multiResult', 'lea 1(%rax),%rbx; ret', [('p','u64',0)], ['u64','u64']),
    ('trampoline', 'ret', [('p','u64',0)], ['u32']),
    ('worker.func1', 'ret', [('p','u64',0)], ['u32']),
    ('badType', 'ret', [('p','badptr',0)], ['u32']),
    ('tooWide', 'ret', [('p','i128',0)], ['i128']),
    ('wrongProducer', 'ret', [('p','u64',0)], ['u32']),
    ('abstractIdentity', 'ret', [('p','u64',0)], ['p32']),
    ('badResultReg', 'ret', [('p','u64',0)], ['u32']),
    ('stackInput', 'ret', [('p','u64',0)], ['u32']),
    ('tooManyIntegers', 'ret', [('a'+str(i),'i64',r) for i,r in enumerate([0,3,2,5,4,8,9,10,11,0])], ['i64']),
    ('tooManyFloats', 'ret', [('a'+str(i),'f64',17+i) for i in range(9)], ['f64']),
]
pair = (0x50, 0x93, 8, 0x53, 0x93, 8)
bits = 'xor %rbx,%rax; ret'
functions.extend([
    ('stringLen', 'mov %rbx,%rax; ret', [('s', 'string', pair)], ['int']),
    ('stringBits', bits, [('s', 'string', pair)], ['u64']),
    ('stringCount', 'xor %edx,%edx; xor %esi,%esi; 1: cmp %rbx,%rsi; jae 3f; '
                    'cmp %cl,(%rax,%rsi); jne 2f; inc %rdx; 2: inc %rsi; jmp 1b; 3: mov %rdx,%rax; ret',
     [('s', 'string', pair), ('wanted', 'u8', 2)], ['int']),
    ('shiftedString', 'mov %rcx,%rax; ret',
     [('bias', 'int', 0), ('s', 'string', (0x53, 0x93, 8, 0x52, 0x93, 8))], ['int']),
    ('rawStringWords', bits, [('data', 'pbyte', 0), ('size', 'int', 3)], ['u64']),
    ('stringWrongOrder', bits, [('s', 'string', (0x53, 0x93, 8, 0x50, 0x93, 8))], ['u64']),
    ('stringShortPiece', bits, [('s', 'string', (0x50, 0x93, 8, 0x53, 0x93, 4))], ['u64']),
    ('stringLookalike', bits, [('s', 'stringlookalike', pair)], ['u64']),
    ('stringNameCollision', 'xor %rbx,%rax; xor %rcx,%rax; ret',
     [('s', 'string', pair), ('s_len', 'int', 2)], ['u64']),
    ('forwardString', 'call main.stringBits; ret', [('s', 'string', pair)], ['u64']),
    ('stringIndex', 'cmp %rbx,%rcx; jae 1f; movzbl (%rax,%rcx),%eax; ret; 1: call runtime.panicIndex; ud2',
     [('s', 'string', pair), ('index', 'int', 2)], ['u8']),
])
second_pair = (0x52, 0x93, 8, 0x55, 0x93, 8)
third_pair = (0x54, 0x93, 8, 0x58, 0x93, 8)
two_bits = 'xor %rbx,%rax; xor %rcx,%rax; xor %rdi,%rax; ret'
functions.extend([
    ('twoStringBits', two_bits, [('a', 'string', pair), ('b', 'string', second_pair)], ['u64']),
    ('twoStringForward', 'call main.twoStringBits; ret',
     [('a', 'string', pair), ('b', 'string', second_pair)], ['u64']),
    ('shiftedTwoStrings', 'lea (%rcx,%rsi),%rax; ret',
     [('bias', 'int', 0), ('a', 'string', (0x53, 0x93, 8, 0x52, 0x93, 8)),
      ('factor', 'f64', 17), ('b', 'string', (0x55, 0x93, 8, 0x54, 0x93, 8))], ['int']),
    ('twoStringWrongOrder', two_bits,
     [('a', 'string', pair), ('b', 'string', (0x55, 0x93, 8, 0x52, 0x93, 8))], ['u64']),
    ('twoStringShortSecond', two_bits,
     [('a', 'string', pair), ('b', 'string', (0x52, 0x93, 8, 0x55, 0x93, 4))], ['u64']),
    ('twoStringWrongKind', two_bits,
     [('a', 'string', pair), ('b', 'stringlookalike', second_pair)], ['u64']),
    ('twoStringCollision', 'xor %rbx,%rax; xor %rcx,%rax; xor %rdi,%rax; xor %rsi,%rax; ret',
     [('a', 'string', pair), ('b', 'string', second_pair), ('b_len', 'int', 4)], ['u64']),
    ('threeStringPairs', 'xor %rbx,%rax; xor %rcx,%rax; xor %rdi,%rax; xor %rsi,%rax; xor %r8,%rax; ret',
     [('a', 'string', pair), ('b', 'string', second_pair), ('c', 'string', third_pair)], ['u64']),
])
lines = ['.text', '.global _start', '_start: ret']
def emit(*items): lines.extend(items)
def string(value): return '.asciz "'+value+'"'
def uleb(value): return '.uleb128 '+str(value)
def ref(name): return '.long type_'+name+'-debug_info'
for name,body,_,_ in functions:
    emit('.p2align 4', '.global main.'+name, '.type main.'+name+',@function', 'main.'+name+':', body,
         '.size main.'+name+',.-main.'+name)
emit('.global runtime.panicIndex', '.type runtime.panicIndex,@function', 'runtime.panicIndex: ud2',
     '.size runtime.panicIndex,.-runtime.panicIndex')
# Functions with no DWARF of their own, around the declared string wrappers.
plain = [
    ('handOn', 'sub $8,%rsp; xor %rbx,%rax; mov %rax,(%rsp); mov %rcx,%rax; mov %rdi,%rbx; '
               'call main.stringBits; xor (%rsp),%rax; add $8,%rsp; ret'),
    ('handOnCaller', 'call main.handOn; ret'),
    ('keepPointer', 'mov %rax,(%rbx); ret'),
    ('keepFirst', 'movzbl (%rax),%eax; ret'),
    ('stash', 'sub $24,%rsp; mov %rax,(%rsp); mov %rcx,8(%rsp); call main.stringLen; '
              'mov (%rsp),%rax; mov 8(%rsp),%rbx; call main.keepPointer; add $24,%rsp; ret'),
]
for name,body in plain:
    emit('.p2align 4', '.global main.'+name, '.type main.'+name+',@function', 'main.'+name+':', body,
         '.size main.'+name+',.-main.'+name)
# Declared string wrappers after them: one hands only its data word on, and
# the others read part of a word or a window across both.
late = [('dataOnly', 'call main.keepFirst; ret', [('s', 'string', pair)], ['u8']),
        ('lenLow', 'mov %ebx,%eax; ret', [('s', 'string', pair)], ['i32']),
        ('lenHigh', 'mov %rbx,%rax; shr $0x20,%rax; ret', [('s', 'string', pair)], ['u32']),
        ('dataByte', 'ret', [('s', 'string', pair)], ['u8']),
        ('straddle', 'mov %rax,-16(%rsp); mov %rbx,-8(%rsp); mov -12(%rsp),%rax; ret', [('s', 'string', pair)], ['u64'])]
for name,body,_,_ in late:
    emit('.p2align 4', '.global main.'+name, '.type main.'+name+',@function', 'main.'+name+':', body,
         '.size main.'+name+',.-main.'+name)
# A caller with no DWARF that passes an empty string over a global's address.
emit('.p2align 4', '.global main.emptyAt', '.type main.emptyAt,@function', 'main.emptyAt:',
     'lea main.state(%rip),%rax; xor %ebx,%ebx; call main.stringLen; ret', '.size main.emptyAt,.-main.emptyAt')
# Stores of a data word through the slot a write barrier leaves in r11, after
# everything above: one handed on as a string first, one split out of the
# function's own string, and one handed on as an empty string. Last, as Go
# compiles `v := a[i]; a[i+1] = v; stringLen(unsafe.String(v, 0))` for a slice of
# pointers, with `indexPanic` standing in for the runtime's bounds panic.
stored = [('barrierStore', 'sub $24,%rsp; mov %rax,(%rsp); call main.stringLen; call main.writeBarrier; '
                           'mov (%rsp),%rdx; mov %rdx,(%r11); add $24,%rsp; ret', None, None),
          ('ownBarrier', 'sub $24,%rsp; mov %rax,(%rsp); call main.writeBarrier; '
                         'mov (%rsp),%rdx; mov %rdx,(%r11); add $24,%rsp; ret', [('s', 'string', pair)], []),
          ('emptyBarrier', 'sub $24,%rsp; mov %rax,(%rsp); xor %ebx,%ebx; call main.stringLen; call main.writeBarrier; '
                           'mov (%rsp),%rdx; mov %rdx,(%r11); add $24,%rsp; ret', None, None),
          ('indexPanic', 'ud2', None, None),
          ('sliceCopy', 'cmp 16(%r14),%rsp; jbe 3f; push %rbp; mov %rsp,%rbp; sub $24,%rsp; mov %rax,40(%rsp); '
                        'cmp %rdi,%rbx; jbe 2f; lea 1(%rdi),%rdx; mov (%rax,%rdi,8),%rsi; cmp %rdx,%rbx; jbe 1f; '
                        'mov %rsi,8(%rax,%rdi,8); mov %rsi,%rax; xor %ebx,%ebx; call main.stringLen; '
                        'add $24,%rsp; pop %rbp; ret; 1: mov %rdx,%rax; mov %rbx,%rcx; call main.indexPanic; '
                        '2: mov %rdi,%rax; mov %rbx,%rcx; call main.indexPanic; 3: ud2', None, None)]
for name,body in [('writeBarrier', 'ret')] + [(name, body) for name,body,_,_ in stored]:
    emit('.p2align 4', '.global main.'+name, '.type main.'+name+',@function', 'main.'+name+':', body,
         '.size main.'+name+',.-main.'+name)
emit('.data', '.global main.state', 'main.state: .long 0',
     '.section .go.buildinfo,"a"', '.balign 16', '.ascii "\\377 Go buildinf:"', '.byte 8,2', '.zero 16',
     '.byte 8', '.ascii "go1.22.5"', '.byte 0', '.section .debug_abbrev,"",@progbits')
def abbrev(number,tag,children,attrs):
    emit(uleb(number), uleb(tag), '.byte '+str(children))
    for name,form in attrs: emit(uleb(name),uleb(form))
    emit('.byte 0,0')
abbrev(1,0x11,1,[(3,8),(0x13,5),(0x25,8)])
abbrev(2,0x2e,1,[(3,8),(0x11,1)])
abbrev(3,5,0,[(3,8),(0x4b,0xc),(0x49,0x10),(2,0x18)])
abbrev(4,0x24,0,[(3,8),(0x3e,0xb),(0xb,0xb),(0x2900,0xb)])
abbrev(5,0xf,0,[(3,8),(0x49,0x10),(0x2900,0xb)])
abbrev(6,0x13,1,[(3,8),(0xb,0xb),(0x2900,0xb)])
abbrev(7,0xd,0,[(3,8),(0x49,0x10),(0x38,0xb)])
abbrev(8,5,0,[(3,8),(0x49,0x10),(2,0x18)])
abbrev(9,0x2e,1,[(3,8),(0x11,1),(0x56,0xc)])
abbrev(10,0x2e,1,[(3,8),(0x20,0xb)])
abbrev(11,5,0,[(3,8),(0x4b,0xc),(0x49,0x10)])
abbrev(12,0x2e,1,[(0x31,0x13),(0x11,1)])
abbrev(13,5,0,[(0x31,0x13),(2,0x18)])
emit('.byte 0', '.section .debug_info,"",@progbits', 'debug_info:')
def cu_start(label,producer='Go cmd/compile go1.22.5; regabi'):
    emit(label+':', '.long '+label+'_end-'+label+'-4', '.short 4', '.long 0', '.byte 8', '.byte 1',
         string('main'), '.short 22', string(producer))
def cu_end(label): emit('.byte 0',label+'_end:')
def function(name,inputs,results):
    emit('.byte '+('9' if name=='trampoline' else '2'),string('main.'+name),'.quad main.'+name)
    if name=='trampoline':emit('.byte 1')
    for param,ty,reg in inputs:
        emit('.byte '+('8' if name=='missingFlag' else '3'),string(param))
        if name!='missingFlag':emit('.byte 0')
        if isinstance(reg, tuple):
            emit(ref(ty), uleb(len(reg)), '.byte '+','.join(map(str, reg)))
        else:
            emit(ref(ty),'.byte 2,0x91,0' if name=='stackInput' else '.byte 1,'+str(0x50+reg))
    for i,ty in enumerate(results):emit('.byte 3',string('~r'+str(i)),'.byte 1',ref(ty),'.byte 1,0x53' if name=='badResultReg' else '.byte 0')
    emit('.byte 0')
cu_start('cu_functions')
for name,_,inputs,results in functions + late + [f for f in stored if f[2] is not None]:
    if name not in ['wrongProducer','abstractIdentity']:function(name,inputs,results)
emit('abstract_function:', '.byte 10',string('main.abstractIdentity'),'.byte 1',
     'abstract_parameter:', '.byte 11',string('p'),'.byte 0',ref('u64'),'.byte 0',
     '.byte 12','.long abstract_function-cu_functions','.quad main.abstractIdentity',
     '.byte 13','.long abstract_parameter-cu_functions','.byte 1,0x50',
     '.byte 3',string('~r0'),'.byte 1',ref('p32'),'.byte 0','.byte 0')
cu_end('cu_functions')
cu_start('cu_types')
for name,size,encoding,kind in [('i64',8,5,6),('u64',8,7,11),('i32',4,5,5),('u32',4,7,10),('i8',1,5,3),('bool',1,2,1),('f64',8,4,14),('i128',16,5,6)]:
    emit('type_'+name+':','.byte 4',string(name),f'.byte {encoding},{size},{kind}')
for name,target in [('p32','i32'),('ppoint','point')]:emit('type_'+name+':','.byte 5',string('*'+target),ref(target),'.byte 22')
emit('type_badptr:', '.byte 5',string('*broken'),'.long 0xfffffff0','.byte 22',
     'type_point:','.byte 6',string('main.point'),'.byte 16,25',
     '.byte 7',string('x'),ref('i64'),'.byte 0', '.byte 7',string('y'),ref('i64'),'.byte 8','.byte 0')
emit('type_int:', '.byte 4', string('int'), '.byte 5,8,2',
     'type_u8:', '.byte 4', string('uint8'), '.byte 7,1,8',
     'type_pbyte:', '.byte 5', string('*uint8'), ref('u8'), '.byte 22')
for label, name, kind in [('string', 'string', 24), ('stringlookalike', 'main.lookalike', 25)]:
    emit('type_'+label+':', '.byte 6', string(name), f'.byte 16,{kind}',
         '.byte 7', string('str'), ref('pbyte'), '.byte 0',
         '.byte 7', string('len'), ref('int'), '.byte 8', '.byte 0')
cu_end('cu_types')
cu_start('cu_old','Go cmd/compile go1.16.15')
function('wrongProducer',[('p','u64',0)],['u32'])
cu_end('cu_old')
emit('.section .note.GNU-stack,"",@progbits')
with tempfile.TemporaryDirectory(prefix='kuna-go-dwarf-') as directory:
    directory=Path(directory);source=directory/'fixture.S';obj=directory/'fixture.o'
    source.write_text('\n'.join(lines)+'\n')
    subprocess.run(['as','--64',str(source),'-o',str(obj)],check=True)
    subprocess.run(['ld','-m','elf_x86_64','-e','_start','-Ttext=0x401000','--build-id=none','-o',str(ROOT/'uncompressed'),str(obj)],check=True)
    subprocess.run(['objcopy','--compress-debug-sections=zlib',str(ROOT/'uncompressed'),str(ROOT/'compressed')],check=True)
print('Built',len(functions),'functions with cross-unit Go DWARF')
