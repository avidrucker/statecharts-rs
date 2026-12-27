// A crash in an async check is an unhandled rejection: print it and fail the run (issue 47), never exit 0.
process.on('unhandledRejection', e=>{console.log('UNHANDLED',String(e&&e.message).slice(0,200)); process.exitCode = 1;});
