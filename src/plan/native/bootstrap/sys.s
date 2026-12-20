.text
.global __syscall4, __syscall5, __syscall6
__syscall4:
__syscall5:
__syscall6:
 mov %rdi,%rax
 mov %rsi,%rdi
 mov %rdx,%rsi
 mov %rcx,%rdx
 mov %r8,%r10
 mov %r9,%r8
 mov 8(%rsp),%r9
 syscall
 ret
