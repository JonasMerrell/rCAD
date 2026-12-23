#pragma once
// OpenCascade's Standard_ErrorHandler (what OCC_CATCH_SIGNALS puts in a try block), kept per thread.
//
// OCCT 7.8 keeps the handlers of all threads in one list behind one mutex, though a thread only ever looks
// for its own. Some of its inner loops open such a block for every point they evaluate
// (GeomLib_CheckCurveOnSurface, in every boolean), so on many cores they spend their time queueing for that
// mutex. The class is defined here instead, with a list per thread and no lock, and build.rs links OCCT
// without its own copy (were both there, linking fails). Included once, by extra.hxx; only where OCCT is
// linked statically and turns signals into exceptions.
#include <Standard_ErrorHandler.hxx>
#include <Standard_Failure.hxx>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <pthread.h>

static thread_local Standard_ErrorHandler *ex_handlers = nullptr; // the innermost first

Standard_ErrorHandler::Standard_ErrorHandler()
    : myPrevious(ex_handlers), myStatus(Standard_HandlerVoid), myThread((Standard_ThreadId)pthread_self()), myCallbackPtr(nullptr) {
  std::memset(&myLabel, 0, sizeof(myLabel));
  ex_handlers = this;
}

void Standard_ErrorHandler::Destroy() {
  Unlink();
  if (myStatus == Standard_HandlerJumped)
    Abort(myCaughtError); // jumped, but not caught
}

void Standard_ErrorHandler::Unlink() {
  Standard_ErrorHandler **at = &ex_handlers;
  while (*at && *at != this)
    at = &(*at)->myPrevious;
  if (!*at)
    return;
  *at = myPrevious;
  myPrevious = nullptr;
  Callback *c = myCallbackPtr;
  myCallbackPtr = nullptr;
  while (c) {
    Callback *next = (Callback *)c->myNext;
    c->DestroyCallback();
    c = next;
  }
}

Standard_Boolean Standard_ErrorHandler::IsInTryBlock() { return FindHandler(Standard_HandlerVoid, Standard_False) != nullptr; }

void Standard_ErrorHandler::Abort(const Handle(Standard_Failure) & error) {
  Standard_ErrorHandler *h = FindHandler(Standard_HandlerVoid, Standard_True);
  if (!h) {
    std::cerr << "*** Abort *** an exception was raised, but no catch was found." << std::endl;
    if (!error.IsNull())
      std::cerr << "\t... The exception is:" << error->GetMessageString() << std::endl;
    std::exit(1);
  }
  h->myStatus = Standard_HandlerJumped;
  longjmp(h->myLabel, 1);
}

Standard_Boolean Standard_ErrorHandler::Catches(const Handle(Standard_Type) & type) {
  Standard_ErrorHandler *h = FindHandler(Standard_HandlerJumped, Standard_False);
  if (!h || h->myCaughtError.IsNull() || !h->myCaughtError->IsKind(type))
    return Standard_False;
  myStatus = Standard_HandlerProcessed;
  return Standard_True;
}

Handle(Standard_Failure) Standard_ErrorHandler::LastCaughtError() {
  Standard_ErrorHandler *h = FindHandler(Standard_HandlerProcessed, Standard_False);
  return h ? h->myCaughtError : Handle(Standard_Failure)();
}

Handle(Standard_Failure) Standard_ErrorHandler::Error() const { return myCaughtError; }

void Standard_ErrorHandler::Error(const Handle(Standard_Failure) & error) {
  Standard_ErrorHandler *h = FindHandler(Standard_HandlerVoid, Standard_False);
  if (!h)
    Abort(error);
  h->myCaughtError = error;
}

/// This thread's innermost handler with `status`; with `unlink`, those further in are taken off the list.
Standard_PErrorHandler Standard_ErrorHandler::FindHandler(const Standard_HandlerStatus status, const Standard_Boolean unlink) {
  Standard_ErrorHandler *h = ex_handlers;
  while (h && h->myStatus != status)
    h = h->myPrevious;
  if (unlink)
    ex_handlers = h;
  return h;
}

Standard_ErrorHandler::Callback::Callback() : myHandler(nullptr), myPrev(nullptr), myNext(nullptr) {}

Standard_ErrorHandler::Callback::~Callback() { UnregisterCallback(); }

void Standard_ErrorHandler::Callback::RegisterCallback() {
  if (myHandler)
    return;
  if (Standard_ErrorHandler *h = FindHandler(Standard_HandlerVoid, Standard_False)) {
    myHandler = h;
    myNext = h->myCallbackPtr;
    if (myNext)
      ((Callback *)myNext)->myPrev = this;
    h->myCallbackPtr = this;
  }
}

void Standard_ErrorHandler::Callback::UnregisterCallback() {
  if (!myHandler)
    return;
  Standard_ErrorHandler *h = (Standard_ErrorHandler *)myHandler;
  if (myNext)
    ((Callback *)myNext)->myPrev = myPrev;
  if (myPrev)
    ((Callback *)myPrev)->myNext = myNext;
  else if (h->myCallbackPtr == this)
    h->myCallbackPtr = (Callback *)myNext;
  myHandler = myNext = myPrev = nullptr;
}
