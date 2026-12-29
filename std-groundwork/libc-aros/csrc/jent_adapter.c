/* Reuse arospkg's adapter unchanged, under private names so an application
 * can link Mbed TLS and its own adapter without symbol collisions. */
#define mbedtls_hardware_poll rs_jent_poll
#define aros_jent_status rs_jent_status
#define aros_jent_shutdown rs_jent_shutdown
#include "vendor/arospkg-entropy/entropy_jent.c"
#include <aros/symbolsets.h>
/* The adapter sets its semaphore up at the first call, under Forbid(), which
 * on an SMP kernel does not keep a second processor out. Do it before the
 * program starts. */
static int rs_jent_setup(void)
{
    InitSemaphore(&lock);
    lock_ready = 1;
    return TRUE;
}
ADD2INIT(rs_jent_setup, 10);
ADD2EXIT(rs_jent_shutdown, 10);
